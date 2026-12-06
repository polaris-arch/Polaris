fn main() {
    // The app and the privileged helper both build this crate and draw the helper token from
    // getrandom; a `--cfg getrandom_backend=...` in RUSTFLAGS would silently move it off the OS
    // CSPRNG, also when the helper is built on its own (src-tauri/build.rs guards the app only).
    assert!(
        std::env::var_os("CARGO_CFG_GETRANDOM_BACKEND").is_none(),
        "getrandom_backend must stay unset: the helper token has to come from the operating system"
    );
}
