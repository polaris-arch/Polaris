fn main() {
    let configuration = slint_build::CompilerConfiguration::new()
        .with_edition((1, 19))
        .with_debug_info(true);
    slint_build::compile_with_config("fixture.slint", configuration)
        .expect("compile desktop update popup");
}
