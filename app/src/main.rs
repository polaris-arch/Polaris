//! Polaris desktop entry. The shared library owns argument handling and admission.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(desktop)]
fn main() {
    polaris_lib::run();
}
