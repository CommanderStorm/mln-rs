// Runs every expression test of the suites. The test fails on a test that
// fails but isn't listed in expected_failures.txt, which names a whole test
// (`to-color/oklch`) or one of its inputs by index (`to-color/oklch#3`), and
// on a listed one that passes.

use std::collections::BTreeSet;

use expression_test::{expected_failures, failures, print_stats, run, suites};

#[test]
fn expression_corpus() {
    let stats = run(&suites(), None, false);
    print_stats(&stats);

    let expected_failures = expected_failures();
    let expected: BTreeSet<&str> = expected_failures.iter().map(String::as_str).collect();

    let mut regressions = Vec::new();
    let mut failing = BTreeSet::new();
    for t in stats.failed.iter().chain(&stats.errored) {
        let unexpected: Vec<String> = failures(t)
            .into_iter()
            .filter(|f| !expected.contains(t.id.as_str()) && !expected.contains(f.as_str()))
            .collect();
        if !unexpected.is_empty() {
            regressions.push((unexpected, t));
        }
        failing.insert(t.id.clone());
        failing.extend(failures(t));
    }
    let typed_mismatches: Vec<String> = stats
        .passed
        .iter()
        .chain(&stats.failed)
        .chain(&stats.errored)
        .flat_map(|t| t.typed_mismatches.iter().map(move |m| format!("{}: {m}", t.id)))
        .collect();
    assert!(typed_mismatches.is_empty(), "typed evaluation disagrees:\n{}", typed_mismatches.join("\n"));

    let checked: BTreeSet<&str> =
        stats.passed.iter().chain(&stats.failed).chain(&stats.errored).map(|t| t.id.as_str()).collect();
    let newly_passing: Vec<&str> = expected
        .iter()
        .copied()
        .filter(|e| checked.contains(e.split_once('#').map_or(*e, |(id, _)| id)) && !failing.contains(*e))
        .collect();

    println!(
        "expression corpus: {} of {} passed ({} failed, {} errored); {} expected failures",
        stats.passed.len(),
        stats.test_count(),
        stats.failed.len(),
        stats.errored.len(),
        expected.len()
    );
    for id in &newly_passing {
        println!("now passing (remove from expected_failures.txt): {id}");
    }
    for (unexpected, t) in &regressions {
        println!("* REGRESSION {}\n{}", unexpected.join(", "), t.text);
    }
    assert!(regressions.is_empty(), "{} expression tests regressed", regressions.len());
    assert!(newly_passing.is_empty(), "{} expected failures pass", newly_passing.len());
}
