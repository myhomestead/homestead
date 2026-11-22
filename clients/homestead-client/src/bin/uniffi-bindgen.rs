//! Generates the Swift and Kotlin bindings:
//! `cargo run -p homestead-client --features bindgen --bin uniffi-bindgen -- generate --library <lib> --language kotlin --out-dir <dir>`
fn main() {
    uniffi::uniffi_bindgen_main()
}
