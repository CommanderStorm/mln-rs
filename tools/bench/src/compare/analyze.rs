//! Statistical comparison, noise thresholds, layout-probe attribution, and
//! Holm-adjusted timing verdicts.

use std::collections::BTreeMap;
use std::path::Path;

use super::workspace::read_samples;
use super::{ALPHA, Base, MetricComparison, Moved, NOISE_FACTOR, Samples, ScenarioComparison, TESTED_TIMES};
use crate::environment::Environment;
use crate::report::Run;
use crate::scenario::{MetricKind, Scenario, Unit};
use crate::stats::{holm, mann_whitney, median, range};

/// The fewest rounds with which a time can move beyond its noise when `tests`
/// scenarios each test it: Holm's adjustment multiplies the smallest
/// p-value by `tests`, and with n rounds per side the smallest p-value of a
/// two-sided Mann-Whitney U test is 2 / C(2n, n), when the sides don't
/// overlap at all.
pub(super) fn min_rounds(tests: usize) -> usize {
    (2..=64)
        .find(|&n| {
            let orderings: f64 = (1..=n).map(|i| (n + i) as f64 / i as f64).product();
            2.0 / orderings * (tests as f64) < ALPHA
        })
        .unwrap_or(usize::MAX)
}

/// Gives each tested time of each scenario of `comparisons` its p-value
/// Holm-adjusted over all the scenarios, so that the chance of marking that
/// time anywhere when it didn't change stays under [`ALPHA`], and marks it
/// if it moved. Each tested time is a question of its own, and adjusting
/// over them all would raise the rounds a comparison needs.
pub(super) fn judge_times(comparisons: &mut [ScenarioComparison]) {
    for name in TESTED_TIMES {
        let mut tested: Vec<&mut MetricComparison> = comparisons
            .iter_mut()
            .filter(|scenario| scenario.not_comparable.is_none())
            .flat_map(|scenario| scenario.metrics.iter_mut())
            .filter(|metric| metric.name == name && metric.kind == MetricKind::Time && metric.p.is_some())
            .collect();
        let p_values: Vec<f64> = tested.iter().map(|metric| metric.p.unwrap_or(1.0)).collect();
        for (metric, p) in tested.iter_mut().zip(holm(&p_values)) {
            metric.p = Some(p);
            if let (Some(b), Some(c), Some(change)) = (metric.base, metric.candidate, metric.change)
                && p < ALPHA
                && change != 0.0
            {
                metric.moved = Some(if c > b { Moved::More } else { Moved::Less });
            }
        }
    }
}

/// Updates `noise` with the largest instruction shift a layout probe in `kept`
/// observed for `scenario` in `environment`.
pub(super) fn accumulate_layout_noise(
    kept: &Samples,
    scenario: &str,
    environment: &Environment,
    noise: &mut BTreeMap<String, f64>,
) {
    let of = |key: &str| -> Vec<&Run> {
        kept.get(key).into_iter().flatten().filter(|run| &run.environment == environment).collect()
    };
    let (base, probe) = (of(scenario), of(&format!("{scenario} (layout probe)")));
    let Some(probe) = probe.first() else { return };
    // Only the base's runs of the probe's harness: another harness's
    // differ by more than where the code lies.
    let base: Vec<&Run> = base.into_iter().filter(|run| run.harness == probe.harness).collect();
    for metric in probe.metrics.iter().filter(|metric| metric.name.starts_with("instructions")) {
        let values: Vec<f64> = base.iter().filter_map(|run| run.metric(&metric.name)).map(|m| m.value).collect();
        if values.is_empty() {
            continue;
        }
        let median = median(&values);
        let moved = relative(metric.value - median, median).abs();
        let largest = noise.entry(metric.name.clone()).or_default();
        *largest = largest.max(moved);
    }
}

/// How far moving the code moves each instruction count of `scenario` in
/// `environment`: for each, the largest fraction of the base's median that
/// the layout probe of any ref compared so far moved it by, from the kept
/// runs in `samples`. How far it moves differs from build to build, so one
/// probe alone tells too little.
pub(super) fn layout_noise(samples: &Path, scenario: &str, environment: &Environment) -> BTreeMap<String, f64> {
    let mut noise: BTreeMap<String, f64> = BTreeMap::new();
    let Ok(entries) = std::fs::read_dir(samples) else { return noise };
    for entry in entries.flatten() {
        let kept = read_samples(&entry.path());
        accumulate_layout_noise(&kept, scenario, environment, &mut noise);
    }
    noise
}

/// The comparison of one scenario's runs: `base`'s and `candidate_runs`,
/// this comparison's. With rounds, the tested time gets its p-value
/// unadjusted, and [`judge_times`] judges it.
pub(super) fn compare_scenario(
    scenario: &Scenario,
    base_side: &Base<'_>,
    candidate_runs: &[Run],
    rounds: Option<usize>,
) -> ScenarioComparison {
    let (base_runs, base_counts) = (base_side.runs, base_side.counts);
    let environment = candidate_runs[0].environment.clone();
    let env_diffs = |other: &Environment| {
        if rounds.is_some() { environment.differences(other) } else { environment.count_differences(other) }
    };
    let not_comparable = base_counts.iter().chain(candidate_runs).find_map(|run| {
        let diffs = env_diffs(&run.environment);
        (!diffs.is_empty()).then(|| format!("the sides ran in different environments ({})", diffs.join("; ")))
    });
    let instructions_comparable =
        base_counts.iter().chain(candidate_runs).all(|run| environment.same_instruction_env(&run.environment));
    let values = |runs: &[Run], name: &str| -> Vec<f64> {
        runs.iter().filter_map(|run| run.metric(name)).map(|metric| metric.value).collect()
    };
    // Every metric either side reported, in the candidate's order.
    let mut names: Vec<(&str, MetricKind, Unit)> = Vec::new();
    for run in candidate_runs.iter().chain(base_runs) {
        for metric in &run.metrics {
            if names.iter().all(|(name, ..)| *name != metric.name) {
                names.push((&metric.name, metric.kind, metric.unit));
            }
        }
    }
    let mut metrics: Vec<MetricComparison> = Vec::new();
    for (name, kind, unit) in names {
        let base = if kind == MetricKind::Time { values(base_runs, name) } else { values(base_counts, name) };
        let candidate = values(candidate_runs, name);
        let base_median = (!base.is_empty()).then(|| median(&base));
        let candidate_median = (!candidate.is_empty()).then(|| median(&candidate));
        let change = base_median.zip(candidate_median).map(|(b, c)| relative(c - b, b));
        let mut comparison = MetricComparison {
            name: name.to_owned(),
            kind,
            unit,
            base: base_median,
            candidate: candidate_median,
            change,
            noise: None,
            p: None,
            moved: None,
        };
        if let (Some(b), Some(c)) = (base_median, candidate_median)
            && kind != MetricKind::Time
            && (!name.starts_with("instructions") || instructions_comparable)
        {
            let mut spread = range(&base).max(range(&candidate));
            if let Some(moved) = base_side.layout.get(name) {
                spread = spread.max(moved * b.abs());
            }
            comparison.noise = Some(relative(spread, b));
            if kind == MetricKind::Count && (c - b).abs() > NOISE_FACTOR * spread {
                comparison.moved = Some(if c > b { Moved::More } else { Moved::Less });
            }
        }
        if rounds.is_some() && kind == MetricKind::Time && TESTED_TIMES.contains(&name) {
            comparison.p = (!base.is_empty() && !candidate.is_empty()).then(|| mann_whitney(&base, &candidate));
        }
        metrics.push(comparison);
    }
    if not_comparable.is_some() {
        for metric in &mut metrics {
            metric.moved = None;
        }
    }
    ScenarioComparison {
        scenario: scenario.name.to_owned(),
        environment,
        not_comparable,
        base_runs: base_counts.len(),
        candidate_runs: candidate_runs.len(),
        metrics,
    }
}

/// `delta` as a fraction of `base`: 0 for no change, infinite for a change
/// from zero.
fn relative(delta: f64, base: f64) -> f64 {
    if delta == 0.0 {
        0.0
    } else if base == 0.0 {
        f64::INFINITY.copysign(delta)
    } else {
        delta / base.abs()
    }
}

#[cfg(test)]
pub(super) mod tests {
    use approx::assert_abs_diff_eq;

    use super::*;
    use crate::compare::workspace::write_samples;
    use crate::scenario::{Kind, Metric};

    pub(in crate::compare) fn run(instructions: f64, wall: f64) -> Run {
        run_with(instructions, 1000.0, wall)
    }

    fn run_with(instructions: f64, allocations: f64, wall: f64) -> Run {
        let count = |name: &str, kind, value| Metric { name: name.to_owned(), kind, unit: Unit::Count, value };
        run_of(vec![
            count("instructions", MetricKind::Count, instructions),
            count("allocations", MetricKind::Count, allocations),
            count("allocations_per_tile", MetricKind::Count, allocations / 10.0),
            Metric { name: "wall".to_owned(), kind: MetricKind::Time, unit: Unit::Ms, value: wall },
            Metric { name: "cpu".to_owned(), kind: MetricKind::Time, unit: Unit::Ms, value: wall },
            Metric { name: "gpu".to_owned(), kind: MetricKind::Time, unit: Unit::Ms, value: 1.0 },
        ])
    }

    fn run_of(metrics: Vec<Metric>) -> Run {
        Run {
            scenario: "micro/test/case".to_owned(),
            kind: Kind::Micro,
            harness: "h".to_owned(),
            environment: Environment::machine(),
            metrics,
        }
    }

    /// A run whose heap held `start` bytes when measuring began and at most
    /// `growth` more during it.
    fn heap_run(start: f64, growth: f64) -> Run {
        let bytes = |name: &str, kind, value| Metric { name: name.to_owned(), kind, unit: Unit::Bytes, value };
        run_of(vec![
            bytes("start_heap", MetricKind::Context, start),
            bytes("peak_heap", MetricKind::Count, growth),
            bytes("absolute_peak_heap", MetricKind::Count, start + growth),
        ])
    }

    pub(in crate::compare) const SCENARIO: Scenario =
        Scenario { name: "micro/test/case", kind: Kind::Micro, question: "?", run: |_| {} };

    fn moved(comparison: &ScenarioComparison, name: &str) -> Option<Moved> {
        comparison.metrics.iter().find(|metric| metric.name == name).unwrap().moved
    }

    fn base<'a>(runs: &'a [Run], layout: &'a BTreeMap<String, f64>) -> Base<'a> {
        Base { runs: &runs[..1], counts: runs, layout }
    }

    #[test]
    fn a_count_moves_beyond_twice_its_noise() {
        let none = BTreeMap::new();
        let runs = [run(1000.0, 1.0), run(1001.0, 1.0), run(1002.0, 1.0)];
        // +0.5% of the median, 1001: over twice the noise of 2.
        let comparison = compare_scenario(&SCENARIO, &base(&runs, &none), &[run(1006.0, 5.0)], None);
        assert_eq!(moved(&comparison, "instructions"), Some(Moved::More));
        // Times have no noise to hold against without rounds.
        assert_eq!(moved(&comparison, "wall"), None);
        // +0.2%: within it.
        let comparison = compare_scenario(&SCENARIO, &base(&runs, &none), &[run(1003.0, 1.0)], None);
        assert_eq!(moved(&comparison, "instructions"), None);
        // A noise of 30 hides a change of 50.
        let noisy = [run(1000.0, 1.0), run(1015.0, 1.0), run(1030.0, 1.0)];
        let comparison = compare_scenario(&SCENARIO, &base(&noisy, &none), &[run(1065.0, 1.0)], None);
        assert_eq!(moved(&comparison, "instructions"), None);
        let comparison = compare_scenario(&SCENARIO, &base(&noisy, &none), &[run(900.0, 1.0)], None);
        assert_eq!(moved(&comparison, "instructions"), Some(Moved::Less));
    }

    #[test]
    fn instructions_take_the_layout_noise_as_noise() {
        let runs = [run(1000.0, 1.0), run(1000.0, 1.0), run(1000.0, 1.0)];
        // +2%, where moving the code has moved the count by 3%.
        let candidate = [run(1020.0, 1.0)];
        let layout = BTreeMap::from([("instructions".to_owned(), 0.03)]);
        let comparison = compare_scenario(&SCENARIO, &base(&runs, &layout), &candidate, None);
        assert_eq!(moved(&comparison, "instructions"), None);
        let comparison = compare_scenario(&SCENARIO, &base(&runs, &BTreeMap::new()), &candidate, None);
        assert_eq!(moved(&comparison, "instructions"), Some(Moved::More));
    }

    #[test]
    fn a_count_that_repeats_moves_beyond_its_noise_with_any_change() {
        let runs = [run(1000.0, 1.0), run(1000.0, 1.0), run(1000.0, 1.0)];
        // One allocation more, and its mean per tile with it.
        let comparison =
            compare_scenario(&SCENARIO, &base(&runs, &BTreeMap::new()), &[run_with(1000.0, 1001.0, 1.0)], None);
        assert_eq!(moved(&comparison, "allocations"), Some(Moved::More));
        assert_eq!(moved(&comparison, "instructions"), None);
        assert_eq!(moved(&comparison, "allocations_per_tile"), Some(Moved::More));
        assert!(comparison.has_count_moved());
    }

    #[test]
    fn layout_noise_is_the_most_any_stored_probe_moved_a_count() {
        let dir = tempfile::tempdir().unwrap();
        let environment = Environment::machine();
        for (commit, probe) in [("a", 1010.0), ("b", 1030.0)] {
            let samples = Samples::from([
                ("micro/test/case".to_owned(), vec![run(1000.0, 1.0), run(1000.0, 1.0)]),
                ("micro/test/case (layout probe)".to_owned(), vec![run(probe, 1.0)]),
            ]);
            write_samples(&dir.path().join(format!("{commit}.json")), &samples).unwrap();
        }
        let noise = layout_noise(dir.path(), "micro/test/case", &environment);
        assert_abs_diff_eq!(noise["instructions"], 0.03, epsilon = 1e-9);
        assert!(!noise.contains_key("allocations"));
    }

    #[test]
    fn a_time_needs_rounds_and_a_significant_change_to_move() {
        let base: Vec<Run> = (0..6).map(|i| run(1000.0, 10.0 + f64::from(i) * 0.01)).collect();
        let slower: Vec<Run> = (0..6).map(|i| run(1000.0, 11.0 + f64::from(i) * 0.01)).collect();
        let same: Vec<Run> = (0..6).map(|i| run(1000.0, 10.005 + f64::from(i) * 0.01)).collect();
        let none = BTreeMap::new();
        let all = |runs| Base { runs, counts: runs, layout: &none };
        let mut comparisons = vec![
            compare_scenario(&SCENARIO, &all(&base), &slower, Some(6)),
            compare_scenario(&SCENARIO, &all(&base), &same, Some(6)),
        ];
        judge_times(&mut comparisons);
        assert_eq!(moved(&comparisons[0], "wall"), Some(Moved::More));
        // Only wall and gpu are tested.
        assert_eq!(moved(&comparisons[0], "cpu"), None);
        assert_eq!(moved(&comparisons[1], "wall"), None);
    }

    #[test]
    fn the_gpu_time_is_tested_on_its_own() {
        let with_gpu = |runs: &mut Vec<Run>, gpu: f64| {
            for (i, run) in runs.iter_mut().enumerate() {
                run.metrics.iter_mut().find(|metric| metric.name == "gpu").unwrap().value = gpu + i as f64 * 0.01;
            }
        };
        let mut base: Vec<Run> = (0..4).map(|_| run(1000.0, 10.0)).collect();
        let mut slower: Vec<Run> = (0..4).map(|_| run(1000.0, 10.0)).collect();
        with_gpu(&mut base, 1.0);
        with_gpu(&mut slower, 2.0);
        let none = BTreeMap::new();
        let mut comparisons =
            vec![compare_scenario(&SCENARIO, &Base { runs: &base, counts: &base, layout: &none }, &slower, Some(4))];
        judge_times(&mut comparisons);
        // Four rounds suffice for one scenario: the wall time's test doesn't
        // raise the gpu time's p-value.
        assert_eq!(moved(&comparisons[0], "gpu"), Some(Moved::More));
        assert_eq!(moved(&comparisons[0], "wall"), None);
    }

    #[test]
    fn rounds_grow_with_the_scenarios_tested() {
        // 2 / C(8, 4) = 0.029 for one scenario; 2 / C(14, 7) x 50 = 0.029.
        assert_eq!(min_rounds(1), 4);
        assert_eq!(min_rounds(2), 5);
        assert_eq!(min_rounds(50), 7);
    }

    #[test]
    fn different_cpus_still_compare_non_instruction_counts_but_not_instructions() {
        let none = BTreeMap::new();
        let base_runs = [run_with(1000.0, 1000.0, 1.0), run_with(1000.0, 1000.0, 1.0), run_with(1000.0, 1000.0, 1.0)];
        let mut other = run_with(2000.0, 1200.0, 1.0);
        other.environment.cpu = "another".to_owned();
        let comparison = compare_scenario(&SCENARIO, &base(&base_runs, &none), &[other], None);
        assert_eq!(comparison.not_comparable, None);
        assert_eq!(moved(&comparison, "instructions"), None);
        assert_eq!(moved(&comparison, "allocations"), Some(Moved::More));
    }

    #[test]
    fn different_arch_or_os_family_are_not_compared() {
        let none = BTreeMap::new();
        let base_runs = [run_with(1000.0, 1000.0, 1.0), run_with(1000.0, 1000.0, 1.0), run_with(1000.0, 1000.0, 1.0)];
        let mut other = run_with(2000.0, 1200.0, 1.0);
        other.environment.arch = "other-arch".to_owned();
        let comparison = compare_scenario(&SCENARIO, &base(&base_runs, &none), &[other], None);
        assert!(comparison.not_comparable.is_some());
        assert_eq!(moved(&comparison, "instructions"), None);
        assert_eq!(moved(&comparison, "allocations"), None);
    }

    #[test]
    fn the_heap_moves_by_its_absolute_peak_and_its_growth_never_its_start() {
        let none = BTreeMap::new();
        let runs = [heap_run(100.0, 10.0), heap_run(100.0, 10.0), heap_run(100.0, 10.0)];
        let verdict = |candidate: Run| {
            let comparison = compare_scenario(&SCENARIO, &base(&runs, &none), &[candidate], None);
            let start = comparison.metrics.iter().find(|metric| metric.name == "start_heap").unwrap();
            assert!(start.noise.is_some() && start.moved.is_none());
            (moved(&comparison, "absolute_peak_heap"), moved(&comparison, "peak_heap"))
        };
        // A lower start, with the same growth: less in all, the same growth.
        assert_eq!(verdict(heap_run(50.0, 10.0)), (Some(Moved::Less), None));
        // A lower start doesn't hide more growth.
        assert_eq!(verdict(heap_run(50.0, 30.0)), (Some(Moved::Less), Some(Moved::More)));
        // A higher start, with the same growth: more in all.
        assert_eq!(verdict(heap_run(120.0, 10.0)), (Some(Moved::More), None));
    }
}
