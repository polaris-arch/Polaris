fn main() {
    let config = slint_build::CompilerConfiguration::new()
        .with_edition((1, 19))
        .with_debug_info(true);
    slint_build::compile_with_config("fixture.slint", config)
        .expect("compile desktop pending layout fixture");
}
