//! Human-readable formatting for [`Comparison`] reports.

use std::fmt::Write as _;

use super::{ALPHA, Comparison, Moved, NOISE_FACTOR, TESTED_TIMES};
use crate::environment::Environment;
use crate::report::{format_value, table};

/// The comparison, for reading.
pub(crate) fn text(comparison: &Comparison) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "mln-bench compare: this checkout against {} ({})",
        comparison.base,
        short(&comparison.base_commit)
    );
    if comparison.base_harness == comparison.harness {
        let _ = writeln!(out, "harness {} on both sides", comparison.harness);
    } else {
        let _ = writeln!(
            out,
            "harness {} on the base and {} on this checkout, each side's own: a change can come from either harness",
            comparison.base_harness, comparison.harness
        );
    }
    for (side, names) in [("the base", &comparison.only_base), ("this checkout", &comparison.only_this)] {
        if !names.is_empty() {
            let _ = writeln!(out, "only {side}'s harness has, not compared: {}", names.join(", "));
        }
    }
    let _ = writeln!(
        out,
        "noise: a count's larger range over either side's runs, and for instructions the most a build laid out \
         differently moved them; a change over {NOISE_FACTOR}x its noise is marked more or less, except in \
         start_heap, which the setup left"
    );
    match comparison.rounds {
        Some(rounds) => {
            let _ = writeln!(
                out,
                "times: {rounds} interleaved rounds; {} each marked when its Mann-Whitney p, Holm-adjusted over \
                 the scenarios, is under {ALPHA}",
                TESTED_TIMES.join(" and ")
            );
        }
        None => {
            let _ = writeln!(out, "times: one run per side, so no noise to hold them against (--rounds <n>)");
        }
    }
    if let Some(load) = comparison.load {
        let _ = writeln!(
            out,
            "load average: {:.1} before the rounds, {:.1} after, which counts the rounds' own work",
            load.before, load.after
        );
    }
    let mut environments: Vec<&Environment> = Vec::new();
    for scenario in &comparison.scenarios {
        if !environments.contains(&&scenario.environment) {
            environments.push(&scenario.environment);
        }
    }
    for environment in environments {
        let _ = writeln!(out, "environment: {environment}");
    }
    for scenario in &comparison.scenarios {
        let _ = writeln!(
            out,
            "\n{} (counts: {} base runs, {} of this checkout)",
            scenario.scenario, scenario.base_runs, scenario.candidate_runs
        );
        if let Some(reason) = &scenario.not_comparable {
            let _ = writeln!(out, "  not comparable: {reason}");
        }
        let mut rows = vec![["metric", "base", "this", "change", "noise", "moved"].map(str::to_owned).to_vec()];
        for metric in &scenario.metrics {
            let value =
                |value: Option<f64>| value.map_or_else(|| "-".to_owned(), |value| format_value(metric.unit, value));
            let noise = match (metric.noise, metric.p) {
                (Some(noise), _) => percent(noise, false),
                (None, Some(p)) => format!("p={p:.3}"),
                (None, None) => String::new(),
            };
            let moved = match metric.moved {
                Some(Moved::More) => "more",
                Some(Moved::Less) => "less",
                None => "",
            };
            rows.push(vec![
                metric.name.clone(),
                value(metric.base),
                value(metric.candidate),
                metric.change.map_or_else(String::new, |change| percent(change, true)),
                noise,
                moved.to_owned(),
            ]);
        }
        out.push_str(&table(&rows));
    }
    let moved = comparison.moved();
    let _ = writeln!(out, "\n{moved} change{} beyond noise", if moved == 1 { "" } else { "s" });
    out
}

fn percent(fraction: f64, signed: bool) -> String {
    if fraction.is_infinite() {
        return if fraction > 0.0 { "new".to_owned() } else { "gone".to_owned() };
    }
    let value = fraction * 100.0;
    let digits = if value.abs() < 1.0 { 2 } else { 1 };
    if signed { format!("{value:+.digits$}%") } else { format!("{value:.digits$}%") }
}

pub(super) fn short(commit: &str) -> &str {
    &commit[..commit.len().min(12)]
}
