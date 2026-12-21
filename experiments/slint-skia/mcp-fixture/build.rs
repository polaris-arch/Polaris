fn main() {
    let config = slint_build::CompilerConfiguration::new()
        .with_edition((1, 19))
        .with_debug_info(true);
    slint_build::compile_with_config("../ui/mcp-fixture.slint", config)
        .expect("compile isolated synthetic Slint component");
}
