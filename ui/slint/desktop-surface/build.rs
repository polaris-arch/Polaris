fn main() {
    let edition = slint_build::CompilerConfiguration::new().with_edition((1, 19));
    slint_build::compile_with_config("../screens/dashboard.slint", edition)
        .expect("compile shared Polaris Slint dashboard");
}
