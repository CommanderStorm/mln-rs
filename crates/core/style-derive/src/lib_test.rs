use super::style_path;

#[test]
fn a_package_that_depends_on_no_mln_rs_crate_gets_mln_style() {
    let path = style_path().unwrap();

    assert_eq!(path.to_string(), ":: mln_style");
}
