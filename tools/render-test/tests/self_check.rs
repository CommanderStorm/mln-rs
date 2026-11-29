// Every test of the suites with its first expected image or result as its
// render: the manifest, each test's options and operations, the comparison
// and the reports. Every test that runs must pass.

use crate::suite;

#[test]
fn self_check() {
    let mut arguments = suite::arguments("self_check");
    arguments.self_check = true;
    assert!(suite::run(&arguments, None).passed());
}
