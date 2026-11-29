use expression_test::{expected_failures, failed_as_expected, print_stats, run, suites};

fn main() {
    let mut args = std::env::args().skip(1);
    let mut filter = None;
    let mut verbose = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-f" | "--filter" => filter = args.next(),
            "-v" | "--verbose" => verbose = true,
            _ => {
                eprintln!("Usage: expression-test [--filter <substring of test ids>] [--verbose]");
                std::process::exit(2);
            }
        }
    }
    let stats = run(&suites(), filter.as_deref(), verbose);
    print_stats(&stats);
    // Fails on a test that fails and isn't in expected_failures.txt.
    let expected = expected_failures();
    let unexpected = stats.failed.iter().chain(&stats.errored).filter(|test| !failed_as_expected(test, &expected));
    std::process::exit(i32::from(unexpected.count() != 0));
}
