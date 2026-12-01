//! Standalone `uniffi-bindgen` entry point.
//!
//! The Kotlin Gradle build runs this binary to generate the bindings from the compiled library,
//! which is why the workspace keeps it as its own crate instead of using the `uniffi` CLI.

/// Defers to UniFFI's argument parser; see `generate --library <dylib> --language kotlin`.
fn main() {
    uniffi::uniffi_bindgen_main()
}
