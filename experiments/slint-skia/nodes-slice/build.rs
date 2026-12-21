fn main() {
    #[cfg(feature = "slint-contract")]
    {
        let config = slint_build::CompilerConfiguration::new()
            .with_edition((1, 19))
            .with_debug_info(true);
        slint_build::compile_with_config("ui/nodes.slint", config)
            .expect("compile the isolated read-only Nodes panel");
    }
}
