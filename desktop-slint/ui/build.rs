fn main() {
    // UI tests look elements up by label, which needs debug info. Release builds leave it out.
    let debug = std::env::var("PROFILE").as_deref() == Ok("debug");
    let config = slint_build::CompilerConfiguration::new()
        .with_edition((1, 19))
        .with_debug_info(debug)
        .with_style("fluent".into());
    slint_build::compile_with_config("app.slint", config).expect("compile app.slint");
}
