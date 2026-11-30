//! The counts' matchers, and a check that the checkout's counts match
//! `baseline.toml`, as `mise run ratchet` does.

use std::path::Path;

use super::{RULES, Source, is_test_file, read_baseline, scan};

/// The counts of `text` at `path`, in `RULES`' order, as the scan counts a
/// file that is all test code when `test_file` is set.
fn counts(path: &str, text: &str, test_file: bool) -> [usize; RULES.len()] {
    let mut source = Source::new(path, text);
    if test_file {
        source.tests.fill(true);
    }
    source.counts()
}

#[test]
fn counts_wall_clock_reads_and_waits_in_tests() {
    let cases = [
        ("let start = Instant::now();", 1),
        ("let now = std::time::SystemTime::now();", 1),
        ("assert!(start.elapsed() < LIMIT);", 1),
        ("std::thread::sleep(Duration::from_millis(5));", 1),
        ("thread::sleep(delay); thread::park_timeout(delay);", 2),
        ("let value = receiver.recv_timeout(delay).unwrap();", 1),
        ("let (guard, _) = condvar.wait_timeout_while(guard, delay, |done| !*done).unwrap();", 1),
        ("let now = clock.now(); clock.advance(delay); clock.sleep(delay);", 0),
        ("let value = receiver.recv().unwrap(); // not recv_timeout, not Instant::now()", 0),
    ];
    for (code, clock) in cases {
        let text = format!("#[cfg(test)]\nmod tests {{\n    fn case() {{\n        {code}\n    }}\n}}\n");
        assert_eq!(counts("crates/a/src/lib.rs", &text, false)[2], clock, "{code}");
    }
}

#[test]
fn counts_a_bare_sleep_only_where_the_file_imports_it_from_std_thread() {
    let imported = "use std::thread::{self, sleep};\n\nfn wait() {\n    sleep(DELAY);\n}\n";
    assert_eq!(counts("crates/a/tests/wait.rs", imported, true)[2], 1);
    let own = "use std::thread::sleep;\n\nfn sleep_for(clock: &Clock) {\n    clock.sleep(DELAY);\n}\n";
    assert_eq!(counts("crates/a/tests/wait.rs", own, true)[2], 0, "a method named sleep isn't the import");
    let held = "struct Held;\n\nimpl Held {\n    fn sleep(&self, delay: Duration) {}\n}\n\nfn wait(held: &Held) {\n    \
                sleep(held, DELAY);\n}\n";
    assert_eq!(counts("crates/a/tests/wait.rs", held, true)[2], 0);
}

#[test]
fn counts_each_line_that_traces_a_test_to_the_cpp_suite() {
    let cases = [
        ("// gtest: TileCover.Antimeridian, from tile_cover.test.cpp", 1),
        ("// Port-only: checks what C++ checks", 1),
        ("// stub_file_source.hpp's mock", 1),
        ("// as mbgl does", 1),
        ("fn gtest_tile_cover() {}", 1),
        ("// gtests-data: the test/tile gtests", 1),
        ("// the tile covers the antimeridian", 0),
        ("let cpp = \"c++\"; let gtester = 1;", 0),
    ];
    for (line, port) in cases {
        let text = format!("#[cfg(test)]\nmod tests {{\n    {line}\n}}\n");
        assert_eq!(counts("crates/a/src/lib.rs", &text, false)[3], port, "{line}");
    }
}

#[test]
fn counts_a_test_file_named_for_gtest_once() {
    let text = "#[test]\nfn draws() {}\n";
    for (path, port) in [
        ("crates/a/src/tests/gtest_sky.rs", 1),
        ("crates/a/src/tests/util_gtest/color.rs", 1),
        ("crates/a/src/tests/sky.rs", 0),
        ("crates/a/src/tests/gtester.rs", 0),
    ] {
        assert_eq!(counts(path, text, true)[3], port, "{path}");
    }
    assert_eq!(counts("crates/a/src/gtest_sky.rs", text, false)[3], 0, "a library file isn't a test file");
}

#[test]
fn counts_the_clock_in_tests_and_port_traces_in_all_first_party_code() {
    let text = "// Ported from the C++ core's gtest suite.\nfn wait() {\n    let start = Instant::now();\n    \
                std::thread::sleep(DELAY);\n}\n";
    assert_eq!(counts("crates/a/src/lib.rs", text, false)[2..], [0, 1]);
    assert_eq!(counts("vendor/a/src/lib.rs", text, false)[2..], [0, 0], "vendor credits its sources");
    assert_eq!(counts("patches/a/src/lib.rs", text, true)[2..], [0, 0], "patches are upstream's");
    assert_eq!(counts("tools/ratchet/src/tests.rs", text, true)[2..], [0, 0], "the tool's tests name the patterns");
    assert_eq!(counts("crates/a/tests/wait.rs", text, true)[2..], [2, 1]);
}

#[test]
fn test_files_are_under_tests_or_in_cfg_test_modules() {
    let modules = Source::new("crates/a/src/map.rs", "#[cfg(test)]\nmod tests;\n").test_modules();
    for (path, test) in [
        ("crates/a/tests/api.rs", true),
        ("examples/desktop/tests/style.rs", true),
        ("crates/a/src/map/tests.rs", true),
        ("crates/a/src/map/tests/camera.rs", true),
        ("crates/a/src/tests/camera.rs", false),
        ("src/layer/tests/x.rs", false),
        ("crates/a/src/map.rs", false),
    ] {
        assert_eq!(is_test_file(path, &modules), test, "{path}");
    }
}

#[test]
#[cfg_attr(
    any(target_os = "android", target_env = "ohos"),
    ignore = "scans the checkout, which the device's copy of this package lacks"
)]
fn the_baseline_is_up_to_date() {
    let manifest_dir = std::env::var_os("CARGO_MANIFEST_DIR").unwrap();
    let manifest_dir = Path::new(&manifest_dir);
    let baseline = read_baseline(&manifest_dir.join("baseline.toml")).unwrap();
    let current = scan(&manifest_dir.join("../..")).unwrap();
    assert!(current == baseline, "the counts differ from tools/ratchet/baseline.toml: run `mise run ratchet`");
}
