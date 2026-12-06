//! Compiles each set in `pass/` and checks that each set in `fail/` gives
//! the error in its `.stderr` file. `TRYBUILD=overwrite` rewrites those
//! files.

#[test]
fn each_set_in_pass_compiles_and_each_in_fail_gives_its_error() {
    let cases = trybuild::TestCases::new();
    cases.pass("tests/property_set_derive/pass/*.rs");
    cases.compile_fail("tests/property_set_derive/fail/*.rs");
}
