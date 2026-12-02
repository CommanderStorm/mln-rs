//! Recording and reusing pre-recorded `mln-bench baseline` JSON snapshots.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::analyze::{accumulate_layout_noise, compare_scenario, layout_noise};
use super::format::short;
use super::workspace::{build, current_binary, git, keep_binary, lock};
use super::{BASELINE_FORMAT, Base, CONFIRM_RUNS, Comparison, SPREAD_RUNS, Samples};
use crate::environment::Environment;
use crate::report::Run;
use crate::runner::run_in_process;
use crate::scenario::Scenario;
use crate::{host, meter, scenarios};

/// Recorded base runs and layout probe runs of one commit, written by
/// `mln-bench baseline --out <path>` and consumed by `compare --base-samples`.
#[derive(Debug, Serialize, Deserialize)]
struct Baseline {
    format: u32,
    commit: String,
    harness: String,
    samples: Samples,
}

/// Matched scenarios and unmatched names between `selected` and a recorded
/// [`Baseline`].
struct BaselineMatch<'a> {
    matched: Vec<(&'a Scenario, &'a [Run])>,
    only_base: Vec<String>,
    only_this: Vec<String>,
}

/// Runs every scenario that `filters` select [`SPREAD_RUNS`] times (plus one
/// `layout-probe` run when hardware instruction counters work), and writes a
/// reusable baseline JSON to `out`.
pub(crate) fn record_baseline(filters: &[String], out: &Path) -> Result<(), String> {
    let selected = scenarios::select(filters);
    if selected.is_empty() {
        return Err("no scenario matches the filters".to_owned());
    }
    let root = PathBuf::from(git(Path::new("."), &["rev-parse", "--show-toplevel"])?);
    if !root.join("tools/bench/profile.toml").exists() {
        return Err(format!("{} has no tools/bench to baseline", root.display()));
    }
    if !git(&root, &["status", "--porcelain", "--untracked-files=no"])?.is_empty() {
        return Err("working tree has uncommitted changes; commit or stash them before recording a baseline".to_owned());
    }
    let commit = git(&root, &["rev-parse", "HEAD"])?;
    let binary = current_binary(&root)?;
    let target = binary.parent().and_then(Path::parent).ok_or("the binary's target directory")?;
    let work = target.join("bench-compare");

    let has_instructions = meter::instruction_counter().is_some();
    let (_lock, binary, probe) = if has_instructions {
        std::fs::create_dir_all(&work).map_err(|error| format!("{}: {error}", work.display()))?;
        let lock = lock(&work)?;
        let binary = keep_binary(&binary, &work.join("bin/baseline"))?;
        eprintln!("mln-bench: building layout probe for {}", short(&commit));
        let built_probe = build(&root, &root.join("Cargo.toml"), Some(&work.join("target")), Some("layout-probe"))?;
        let probe = keep_binary(&built_probe, &work.join("bin/baseline-probe"))?;
        (Some(lock), binary, Some(probe))
    } else {
        (None, binary, None)
    };

    let _measuring = host::measuring(false)?;
    let mut samples = Samples::new();
    let mut harness = env!("MLN_BENCH_HARNESS").to_owned();
    for scenario in &selected {
        let mut runs = Vec::with_capacity(SPREAD_RUNS);
        for round in 0..SPREAD_RUNS {
            eprintln!("mln-bench: {}: baseline run {} of {SPREAD_RUNS}", scenario.name, round + 1);
            let run = run_in_process(&binary, scenario.name, None)?;
            harness.clone_from(&run.harness);
            runs.push(run);
        }
        samples.insert(scenario.name.to_owned(), runs);
    }

    if let Some(probe) = &probe {
        eprintln!("mln-bench: running layout probe");
        for scenario in &selected {
            let run = run_in_process(probe, scenario.name, None)?;
            samples.insert(format!("{} (layout probe)", scenario.name), vec![run]);
        }
    }

    let baseline = Baseline { format: BASELINE_FORMAT, commit, harness, samples };
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
    }
    let json = serde_json::to_string(&baseline).map_err(|error| error.to_string())?;
    std::fs::write(out, json).map_err(|error| format!("{}: {error}", out.display()))?;
    eprintln!("mln-bench: wrote baseline to {}", out.display());
    Ok(())
}

/// Checks whether `baseline` can satisfy a fast-path count comparison for
/// `selected` scenarios on `machine`. Allows baselines from a recent commit or
/// different harness by matching scenarios by name, requiring only the same
/// format, OS family, and architecture.
fn match_baseline<'a>(
    baseline: &'a Baseline,
    selected: &[&'a Scenario],
    filters: &[String],
    machine: &Environment,
) -> Result<BaselineMatch<'a>, String> {
    if baseline.format != BASELINE_FORMAT {
        return Err(format!("unsupported baseline format {}", baseline.format));
    }
    let Some(sample_env) = baseline.samples.values().flatten().next().map(|run| &run.environment) else {
        return Err("baseline has no runs".to_owned());
    };
    if sample_env.os_family() != machine.os_family() || sample_env.arch != machine.arch {
        return Err(format!(
            "baseline is for {} {} (this machine is {} {})",
            sample_env.os_family(),
            sample_env.arch,
            machine.os_family(),
            machine.arch,
        ));
    }

    let mut matched = Vec::new();
    let mut only_this = Vec::new();
    for &scenario in selected {
        match baseline.samples.get(scenario.name) {
            Some(runs) if !runs.is_empty() => matched.push((scenario, runs.as_slice())),
            _ => only_this.push(scenario.name.to_owned()),
        }
    }
    let only_base = baseline
        .samples
        .iter()
        .filter(|(name, runs)| {
            !runs.is_empty()
                && !name.ends_with(" (layout probe)")
                && (filters.is_empty() || filters.iter().any(|f| name.contains(f)))
                && selected.iter().all(|scenario| scenario.name != *name)
        })
        .map(|(name, _)| name.clone())
        .collect();
    if matched.is_empty() {
        return Err("no selected scenario is in the baseline".to_owned());
    }
    Ok(BaselineMatch { matched, only_base, only_this })
}

/// Compares `candidate` against a pre-recorded `baseline_path` when its format,
/// OS family, and architecture are compatible, returning `Ok(None)` to fall
/// back to building `<ref>` otherwise.
pub(super) fn try_compare_with_baseline(
    candidate: &Path,
    selected: &[&Scenario],
    filters: &[String],
    baseline_path: &Path,
    samples_dir: &Path,
    base_label: &str,
) -> Result<Option<Comparison>, String> {
    let raw = match std::fs::read_to_string(baseline_path) {
        Ok(raw) => raw,
        Err(error) => {
            eprintln!(
                "mln-bench: cached baseline {} unreadable ({error}); building {base_label}",
                baseline_path.display()
            );
            return Ok(None);
        }
    };
    let baseline: Baseline = match serde_json::from_str(&raw) {
        Ok(baseline) => baseline,
        Err(error) => {
            eprintln!(
                "mln-bench: cached baseline {} invalid ({error}); building {base_label}",
                baseline_path.display()
            );
            return Ok(None);
        }
    };

    let machine = Environment::machine();
    let BaselineMatch { matched, only_base, only_this } = match match_baseline(&baseline, selected, filters, &machine) {
        Ok(m) => m,
        Err(reason) => {
            eprintln!("mln-bench: cached baseline unusable ({reason}); building {base_label}");
            return Ok(None);
        }
    };

    let mut harness = env!("MLN_BENCH_HARNESS").to_owned();
    eprintln!(
        "mln-bench: reusing baseline from {} ({} scenarios{})",
        short(&baseline.commit),
        matched.len(),
        if baseline.harness == harness { "" } else { ", harness differs" },
    );
    let _measuring = host::measuring(false)?;
    let mut comparisons = Vec::with_capacity(matched.len());
    for (scenario, base_counts) in matched {
        eprintln!("mln-bench: {}: this checkout", scenario.name);
        let mut candidate_runs = vec![run_in_process(candidate, scenario.name, None)?];
        harness.clone_from(&candidate_runs[0].harness);
        let mut layout = BTreeMap::new();
        if candidate_runs[0].environment.instruction_counter.is_some() {
            layout = layout_noise(samples_dir, scenario.name, &candidate_runs[0].environment);
            accumulate_layout_noise(&baseline.samples, scenario.name, &candidate_runs[0].environment, &mut layout);
        }
        let base_side = Base { runs: &base_counts[..1], counts: base_counts, layout: &layout };
        let mut comparison = compare_scenario(scenario, &base_side, &candidate_runs, None);
        if comparison.has_count_moved() {
            while candidate_runs.len() < CONFIRM_RUNS {
                eprintln!("mln-bench: {}: this checkout again, to confirm its changes", scenario.name);
                candidate_runs.push(run_in_process(candidate, scenario.name, None)?);
            }
            comparison = compare_scenario(scenario, &base_side, &candidate_runs, None);
        }
        comparisons.push(comparison);
    }

    Ok(Some(Comparison {
        base: base_label.to_owned(),
        base_commit: baseline.commit,
        harness,
        base_harness: baseline.harness,
        only_base,
        only_this,
        rounds: None,
        load: None,
        scenarios: comparisons,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compare::analyze::tests::{SCENARIO, run};
    use crate::scenario::Kind;

    #[test]
    fn baseline_matches_recent_commits_different_cpus_and_partial_harnesses() {
        const OTHER: Scenario = Scenario { name: "micro/other", kind: Kind::Micro, question: "?", run: |_| {} };
        let samples = Samples::from([
            ("micro/test/case".to_owned(), vec![run(1000.0, 1.0), run(1001.0, 1.0), run(1002.0, 1.0)]),
            ("micro/test/case (layout probe)".to_owned(), vec![run(1025.0, 1.0)]),
            ("micro/removed".to_owned(), vec![run(500.0, 1.0)]),
        ]);
        let baseline =
            Baseline { format: BASELINE_FORMAT, commit: "abc1234".to_owned(), harness: "old".to_owned(), samples };
        let mut machine = Environment::machine();
        machine.cpu = "different-cpu".to_owned();

        let matched = match_baseline(&baseline, &[&SCENARIO, &OTHER], &[], &machine).unwrap();
        assert_eq!(matched.matched.len(), 1);
        assert_eq!(matched.matched[0].0.name, SCENARIO.name);
        assert_eq!(matched.matched[0].1.len(), 3);
        assert_eq!(matched.only_this, vec!["micro/other"]);
        assert_eq!(matched.only_base, vec!["micro/removed"]);

        let mut noise = BTreeMap::new();
        accumulate_layout_noise(&baseline.samples, SCENARIO.name, &Environment::machine(), &mut noise);
        assert!((noise["instructions"] - (24.0 / 1001.0)).abs() < 1e-9);

        // Wrong architecture is rejected before running any scenarios.
        let mut wrong_arch = machine.clone();
        wrong_arch.arch = "different-arch".to_owned();
        assert!(match_baseline(&baseline, &[&SCENARIO], &[], &wrong_arch).is_err());

        // No overlapping scenarios falls back.
        assert!(match_baseline(&baseline, &[&OTHER], &[], &machine).is_err());
    }
}
