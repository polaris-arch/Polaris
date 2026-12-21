fn main() {
    let compile = slint_build::CompilerConfiguration::new().with_edition((1, 19));
    slint_build::compile_with_config("ui/dashboard.slint", compile)
        .expect("compile pinned Slint UI");
}
