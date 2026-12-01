fn main() {
    render_test::log_to_stderr();
    let args: Vec<String> = std::env::args().skip(1).collect();
    std::process::exit(render_test::main(&args, Some(render_test::map::factory(render_test::registry()))));
}
