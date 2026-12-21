#[path = "src/palette.rs"]
mod palette;

use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=POLARIS_POC_REPO");
    println!("cargo:rerun-if-changed=ui/fold_probe.slint");
    println!("cargo:rerun-if-changed=src/palette.rs");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("android") {
        return;
    }
    let repo = env::var_os("POLARIS_POC_REPO")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let base = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
            base.ancestors()
                .find(|p| p.join("ui/src/styles/tokens.resolved.css").is_file())
                .expect("set POLARIS_POC_REPO to the checked-out Polaris dev")
                .to_path_buf()
        });
    let css = repo.join("ui/src/styles/tokens.resolved.css");
    println!("cargo:rerun-if-changed={}", css.display());
    let css = fs::read_to_string(css).expect("read the existing Polaris mobile tokens");
    let mut source = fs::read_to_string("ui/fold_probe.slint").unwrap();
    for (name, selector) in [("L", ":root {"), ("D", ":root[data-theme='dark'] {")] {
        for token in ["bg", "surface", "line", "fg", "fg-dim"] {
            let [r, g, b] = palette::extract(&css, selector, token)
                .unwrap_or_else(|| panic!("missing literal {selector} --{token}"));
            source = source.replace(
                &format!("@{name}:{token}@"),
                &format!("#{r:02x}{g:02x}{b:02x}"),
            );
        }
    }
    let generated = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("fold_probe.slint");
    fs::write(&generated, source).unwrap();
    slint_build::compile(generated).expect("compile Android fold probe");
}
