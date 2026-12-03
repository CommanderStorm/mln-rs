//! `mln-bench compare <ref>`: this checkout, uncommitted changes included,
//! against a Git ref, both sides running this checkout's harness, or with
//! `--own-harness` each side its own.
//!
//! The ref is checked out in a Git worktree under `<target>/bench-compare`,
//! which the next comparison reuses, with this checkout's harness laid over
//! it: `tools/bench`, and the libraries' `bench` modules, the entry points
//! that micro scenarios call. Both sides build with this checkout's
//! toolchain and `profile.toml`, so they differ only in the libraries. When
//! the harness doesn't build against the ref, the comparison stops. Every
//! run reports its harness id (build.rs), and the comparison refuses runs
//! whose ids differ.
//!
//! With `--own-harness`, the ref builds as it is, its own harness included,
//! with this checkout's toolchain and `profile.toml`: for a ref whose
//! libraries this checkout's harness doesn't build against, such as one
//! from before a change to a `bench` module's API. The sides compare the
//! scenarios both harnesses have, by name, and the report warns that their
//! harnesses differ, so that a change can come from either harness.
//!
//! Counts: each side runs once per scenario, and the ref's runs are kept
//! under `<target>/bench-compare/samples`, by commit and `profile.toml`, to
//! measure how much a count moves from run to run (its noise) without
//! running the ref again next time; the ref runs again only until it has
//! [`SPREAD_RUNS`] of them.
//! A scenario whose counts move beyond their noise runs again on this
//! checkout, until it has [`CONFIRM_RUNS`], and its counts come from those
//! runs. The instructions a scenario retires also move with where the
//! compiler and linker put its code, which any edit to the binary can change,
//! by up to a few percent in some scenarios: each ref is built a second time
//! with the harness's `layout-probe` feature, which only moves code, and the
//! most that any stored probe has moved a scenario's instructions counts as
//! their noise too. The report shows every metric's change and its noise,
//! and marks a count that moved by over [`NOISE_FACTOR`] times its noise,
//! however little: one that repeats exactly is marked for any change. The
//! reader weighs what matters.
//! Times: one run per side has no noise to hold them against, unless
//! `--rounds` asks for interleaved rounds, which a rank test compares: the
//! wall-clock time, and the GPU's where the device times it. Rounds run
//! alone among the machine's benchmark runs ([`host::measuring`]), and not
//! while its load is over `--max-load`.

mod analyze;
mod baseline;
mod format;
mod workspace;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use analyze::{compare_scenario, judge_times, layout_noise, min_rounds};
pub(crate) use baseline::record_baseline;
use baseline::try_compare_with_baseline;
use format::short;
pub(crate) use format::text;
use serde::{Deserialize, Serialize};
use workspace::{
    build, current_binary, git, has_layout_probe, keep_binary, lock, prepare_tree, read, read_samples, samples_name,
    write_samples,
};

use crate::environment::Environment;
use crate::report::Run;
use crate::runner::{run_in_process, warm_up};
use crate::scenario::{MetricKind, Scenario, Unit};
use crate::{host, meter, scenarios};

/// The base's runs a count's noise needs at least.
const SPREAD_RUNS: usize = 3;
/// The base's runs kept for each scenario, the latest.
const KEPT_RUNS: usize = 8;
/// This checkout's runs of a scenario whose counts moved beyond their noise
/// in one.
const CONFIRM_RUNS: usize = 3;
/// How many times its noise a count must move by to be marked.
const NOISE_FACTOR: f64 = 2.0;
/// A time is marked when its Holm-adjusted p-value is below this.
const ALPHA: f64 = 0.05;
/// The times that rounds test, each on its own: the wall-clock time, and
/// the GPU's, which on a GPU can change while the wall-clock time, mostly
/// the CPU's work, doesn't. A scenario's other times move with them.
const TESTED_TIMES: [&str; 2] = ["wall", "gpu"];
/// The JSON format version for recorded `mln-bench baseline` snapshots.
const BASELINE_FORMAT: u32 = 1;

type Samples = BTreeMap<String, Vec<Run>>;

pub(crate) struct Options {
    pub(crate) base: String,
    pub(crate) filters: Vec<String>,
    /// Interleaved rounds per side, for times; none for one run per side.
    pub(crate) rounds: Option<usize>,
    /// The load average over which rounds don't run.
    pub(crate) max_load: f64,
    /// Whether the ref runs its own harness instead of this checkout's.
    pub(crate) own_harness: bool,
    /// Optional pre-recorded baseline JSON (`mln-bench baseline --out`) to
    /// reuse when its harness and environment match this checkout.
    pub(crate) base_samples: Option<PathBuf>,
}

/// Which way a metric moved, when it moved beyond its noise. Lower is
/// better for every metric.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Moved {
    More,
    Less,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct MetricComparison {
    pub(crate) name: String,
    pub(crate) kind: MetricKind,
    pub(crate) unit: Unit,
    /// The median of each side's runs; none where the side lacks the metric.
    pub(crate) base: Option<f64>,
    pub(crate) candidate: Option<f64>,
    /// The candidate's change from the base, as a fraction of the base.
    pub(crate) change: Option<f64>,
    /// A count's noise, as a fraction of the base: the larger range of
    /// either side's runs, or for instructions the most a stored layout
    /// probe moved them, if that is larger.
    pub(crate) noise: Option<f64>,
    /// A tested time's p-value with rounds, Holm-adjusted over every
    /// scenario of the comparison.
    pub(crate) p: Option<f64>,
    /// Which way the metric moved, if beyond its noise.
    pub(crate) moved: Option<Moved>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct ScenarioComparison {
    pub(crate) scenario: String,
    pub(crate) environment: Environment,
    /// Why the scenario's changes aren't held against their noise, if they
    /// aren't.
    pub(crate) not_comparable: Option<String>,
    /// The base's runs its counts used, and the candidate's.
    pub(crate) base_runs: usize,
    pub(crate) candidate_runs: usize,
    pub(crate) metrics: Vec<MetricComparison>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Comparison {
    pub(crate) base: String,
    pub(crate) base_commit: String,
    /// The harness ids of this checkout's runs and of the base's, which
    /// differ only with `--own-harness`.
    pub(crate) harness: String,
    pub(crate) base_harness: String,
    /// The scenarios of the filters that only the base's harness has, and
    /// that only this checkout's has, which aren't compared.
    pub(crate) only_base: Vec<String>,
    pub(crate) only_this: Vec<String>,
    pub(crate) rounds: Option<usize>,
    /// With rounds, where the system keeps a load average: the machine's
    /// before the rounds and after them. The one after counts the rounds'
    /// own work.
    pub(crate) load: Option<Load>,
    pub(crate) scenarios: Vec<ScenarioComparison>,
}

/// The machine's load average around a comparison's rounds.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(crate) struct Load {
    pub(crate) before: f64,
    pub(crate) after: f64,
}

/// The base's runs of one scenario.
struct Base<'a> {
    /// This comparison's, for times.
    runs: &'a [Run],
    /// These and kept ones, for counts.
    counts: &'a [Run],
    /// The most that a stored layout probe moved each of the scenario's
    /// instruction counts, as a fraction of the base ([`layout_noise`]).
    layout: &'a BTreeMap<String, f64>,
}

impl Comparison {
    /// How many metrics moved beyond their noise.
    pub(crate) fn moved(&self) -> usize {
        self.scenarios.iter().flat_map(|scenario| &scenario.metrics).filter(|metric| metric.moved.is_some()).count()
    }
}

impl ScenarioComparison {
    fn has_count_moved(&self) -> bool {
        self.metrics.iter().any(|metric| metric.kind == MetricKind::Count && metric.moved.is_some())
    }
}

/// Builds both sides, runs the scenarios `options.filters` selects and
/// compares them.
pub(crate) fn compare(options: &Options) -> Result<Comparison, String> {
    let selected = scenarios::select(&options.filters);
    if selected.is_empty() {
        return Err("no scenario matches the filters".to_owned());
    }
    if let Some(rounds) = options.rounds {
        let needed = min_rounds(selected.len());
        if rounds < needed {
            return Err(format!(
                "--rounds {rounds} can't tell a time's change from noise among {} scenarios: that takes at least {needed} \
                 rounds, or fewer scenarios (--filter)",
                selected.len()
            ));
        }
    }
    // The checkout the comparison runs in, found at run time: a path built
    // into the binary would differ between the sides' builds, and move the
    // data that their code addresses.
    let root = PathBuf::from(git(Path::new("."), &["rev-parse", "--show-toplevel"])?);
    if !root.join("tools/bench/profile.toml").exists() {
        return Err(format!("{} has no tools/bench to compare with", root.display()));
    }
    let own = options.own_harness;
    let candidate = current_binary(&root)?;
    // <target>/benchmark/mln-bench: the comparison works in <target>.
    let target = candidate.parent().and_then(Path::parent).ok_or("the binary's target directory")?;
    let work = target.join("bench-compare");

    if let Some(baseline_path) = &options.base_samples
        && options.rounds.is_none()
        && !own
        && let Some(comparison) = try_compare_with_baseline(
            &candidate,
            &selected,
            &options.filters,
            baseline_path,
            &work.join("samples"),
            &options.base,
        )?
    {
        return Ok(comparison);
    }

    let commit = git(&root, &["rev-parse", "--verify", &format!("{}^{{commit}}", options.base)])?;
    std::fs::create_dir_all(&work).map_err(|error| format!("{}: {error}", work.display()))?;
    let _lock = lock(&work)?;

    let whose = if own { "its own" } else { "this checkout's" };
    eprintln!("mln-bench: building {} ({}) with {whose} harness", options.base, short(&commit));
    let tree = work.join("tree");
    prepare_tree(&root, &tree, &commit, !own)?;
    let base_target = work.join("target");
    let base = build(&root, &tree.join("Cargo.toml"), Some(&base_target), None).map_err(|error| {
        if own {
            format!(
                "{error}\n\nThe harness of {} ({}) doesn't build with this checkout's toolchain and profile.toml.",
                options.base,
                short(&commit)
            )
        } else {
            format!(
                "{error}\n\nThis checkout's harness, with its libraries' bench modules, doesn't build against {} ({}). \
                 Compare with each side's own harness instead (--own-harness), or commit the library code a scenario \
                 or entry point needs with it, then compare later changes with that commit (tools/bench/README.md).",
                options.base,
                short(&commit)
            )
        }
    })?;
    // Both builds of the ref link to the same path, so each is copied out.
    let base = keep_binary(&base, &work.join("bin/base"))?;
    let has_instructions = meter::instruction_counter().is_some();
    let probe = if !has_instructions {
        None
    } else if own && !has_layout_probe(&tree) {
        eprintln!(
            "mln-bench: the harness of {} has no layout probe, so its instructions' noise comes from the probes of \
             refs compared before",
            options.base
        );
        None
    } else {
        eprintln!("mln-bench: building {} ({}) again, with its code at other addresses", options.base, short(&commit));
        let probe = build(&root, &tree.join("Cargo.toml"), Some(&base_target), Some("layout-probe"))?;
        Some(keep_binary(&probe, &work.join("bin/probe"))?)
    };
    let (scenarios, only_base, only_this) = if own {
        match_scenarios(&selected, &scenario_names(&base, &options.filters)?)
    } else {
        (selected, vec![], vec![])
    };
    for (side, names) in [(options.base.as_str(), &only_base), ("this checkout", &only_this)] {
        if !names.is_empty() {
            eprintln!("mln-bench: only {side}'s harness has {}, which isn't compared", names.join(", "));
        }
    }
    if scenarios.is_empty() {
        return Err(format!("no scenario of the filters is in both harnesses, this checkout's and {}'s", options.base));
    }

    let _measuring = host::measuring(options.rounds.is_some())?;
    let load_before = options.rounds.and_then(|_| host::load_average());
    if let Some(load) = load_before
        && load > options.max_load
    {
        return Err(format!(
            "the machine's load average is {load:.1}, over --max-load {:.1}: times measured now would mislead. \
             Run the rounds when the machine is quiet, or compare counts without --rounds",
            options.max_load
        ));
    }

    let profile = read(&root.join("tools/bench/profile.toml"))?;
    let samples_path = work.join("samples").join(samples_name(&commit, &profile));
    let mut samples = read_samples(&samples_path);
    if options.rounds.is_some() {
        eprintln!("mln-bench: warming up both sides before timed rounds");
        warm_up(&base, &scenarios)?;
        warm_up(&candidate, &scenarios)?;
    }

    let mut base_harness = String::new();
    let mut harness = env!("MLN_BENCH_HARNESS").to_owned();
    let mut comparisons = Vec::new();
    for (index, scenario) in scenarios.iter().enumerate() {
        let (base_runs, mut candidate_runs) = run_sides(scenario, index, &base, &candidate, options.rounds)?;
        if base_harness.is_empty() {
            base_harness.clone_from(&base_runs[0].harness);
            harness.clone_from(&candidate_runs[0].harness);
            if base_harness != harness && own {
                let changes = git(
                    &root,
                    &["diff", "--stat", &commit, "--", "tools/bench", "crates/**/src/bench.rs", "ffi/*/src/bench.rs"],
                )?;
                eprintln!(
                    "mln-bench: warning: the sides run different harnesses, so a change can come from the harness as \
                     well as the libraries:\n {changes}"
                );
            }
        }
        if let Some(probe) = &probe {
            let key = format!("{} (layout probe)", scenario.name);
            let probed = samples.get(&key).is_some_and(|runs| runs.iter().any(|run| run.harness == base_harness));
            if !probed {
                eprintln!("mln-bench: {}: layout probe", scenario.name);
                samples.insert(key, vec![run_in_process(probe, scenario.name, None)?]);
            }
        }
        let kept = samples.entry(scenario.name.to_owned()).or_default();
        let environment = &base_runs[0].environment;
        kept.retain(|run| run.harness == base_harness && run.environment.count_differences(environment).is_empty());
        let mut base_counts = kept.clone();
        base_counts.extend(base_runs.iter().cloned());
        while base_counts.len() < SPREAD_RUNS {
            eprintln!("mln-bench: {}: another base run, for the noise", scenario.name);
            base_counts.push(run_in_process(&base, scenario.name, None)?);
        }
        let fresh = base_counts.len() - kept.len();
        kept.extend(base_counts[base_counts.len() - fresh..].iter().cloned());
        let excess = kept.len().saturating_sub(KEPT_RUNS);
        kept.drain(..excess);
        write_samples(&samples_path, &samples)?;
        let layout = if has_instructions {
            layout_noise(&work.join("samples"), scenario.name, environment)
        } else {
            BTreeMap::new()
        };
        let base_side = Base { runs: &base_runs, counts: &base_counts, layout: &layout };
        let mut comparison = compare_scenario(scenario, &base_side, &candidate_runs, options.rounds);
        if options.rounds.is_none() && comparison.has_count_moved() {
            while candidate_runs.len() < CONFIRM_RUNS {
                eprintln!("mln-bench: {}: this checkout again, to confirm its changes", scenario.name);
                candidate_runs.push(run_in_process(&candidate, scenario.name, None)?);
            }
            comparison = compare_scenario(scenario, &base_side, &candidate_runs, options.rounds);
        }
        comparisons.push(comparison);
    }
    if options.rounds.is_some() {
        judge_times(&mut comparisons);
    }
    Ok(Comparison {
        base: options.base.clone(),
        base_commit: commit,
        harness,
        base_harness,
        only_base,
        only_this,
        rounds: options.rounds,
        load: load_before.zip(host::load_average()).map(|(before, after)| Load { before, after }),
        scenarios: comparisons,
    })
}

/// The names of the scenarios that `filters` select in the harness `binary`.
fn scenario_names(binary: &Path, filters: &[String]) -> Result<Vec<String>, String> {
    #[derive(Deserialize)]
    struct Listed {
        name: String,
    }
    let mut command = Command::new(binary);
    command.args(["list", "--json"]);
    for filter in filters {
        command.args(["--filter", filter]);
    }
    let output = command.stderr(Stdio::inherit()).output().map_err(|error| format!("{}: {error}", binary.display()))?;
    if !output.status.success() {
        return Err(format!("{} list failed ({})", binary.display(), output.status));
    }
    let listed: Vec<Listed> =
        serde_json::from_slice(&output.stdout).map_err(|error| format!("{} list: {error}", binary.display()))?;
    Ok(listed.into_iter().map(|listed| listed.name).collect())
}

/// The scenarios of `selected`, this checkout's, that the base's harness has
/// too, by name, in this checkout's order; then the names of those only the
/// base has, and of those only this checkout has.
fn match_scenarios<'a>(selected: &[&'a Scenario], base: &[String]) -> (Vec<&'a Scenario>, Vec<String>, Vec<String>) {
    let (both, only_this): (Vec<&Scenario>, Vec<&Scenario>) =
        selected.iter().partition(|scenario| base.iter().any(|name| name == scenario.name));
    let only_base =
        base.iter().filter(|name| selected.iter().all(|scenario| scenario.name != *name)).cloned().collect();
    (both, only_base, only_this.iter().map(|scenario| scenario.name.to_owned()).collect())
}

/// Runs `scenario` on both sides: once each, or `rounds` times each in
/// ABBA order, so that drift in the machine's load hits both alike. With
/// one run each, the side that goes first alternates between scenarios.
fn run_sides(
    scenario: &Scenario,
    index: usize,
    base: &Path,
    candidate: &Path,
    rounds: Option<usize>,
) -> Result<(Vec<Run>, Vec<Run>), String> {
    let mut base_runs = Vec::new();
    let mut candidate_runs = Vec::new();
    let rounds_count = rounds.unwrap_or(1);
    for round in 0..rounds_count {
        let base_first = match rounds {
            Some(_) => round % 4 == 0 || round % 4 == 3,
            None => index.is_multiple_of(2),
        };
        for is_base in [base_first, !base_first] {
            let side = if is_base { "base" } else { "this checkout" };
            eprintln!("mln-bench: {}: {side}, round {} of {rounds_count}", scenario.name, round + 1);
            if is_base {
                base_runs.push(run_in_process(base, scenario.name, None)?);
            } else {
                candidate_runs.push(run_in_process(candidate, scenario.name, None)?);
            }
        }
    }
    Ok((base_runs, candidate_runs))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scenario::Kind;

    #[test]
    fn matches_the_sides_scenarios_by_name() {
        const fn scenario(name: &'static str) -> Scenario {
            Scenario { name, kind: Kind::Micro, question: "?", run: |_| {} }
        }
        let (a, b, c) = (scenario("micro/a"), scenario("micro/b"), scenario("micro/c"));
        let base = ["micro/c".to_owned(), "micro/old".to_owned(), "micro/a".to_owned()];
        let (both, only_base, only_this) = match_scenarios(&[&a, &b, &c], &base);
        assert_eq!(both.iter().map(|scenario| scenario.name).collect::<Vec<_>>(), ["micro/a", "micro/c"]);
        assert_eq!(only_base, ["micro/old"]);
        assert_eq!(only_this, ["micro/b"]);
    }
}
