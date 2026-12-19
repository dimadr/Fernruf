// Isolated WKWebView acceptance only. See tests/astra-native.mjs.
#![allow(unexpected_cfgs, dead_code, unused_imports)]
#[cfg(not(all(test, astra_ui)))]
fn main() {
    panic!("Use tests/astra-native.mjs");
}
#[cfg(all(test, astra_ui))]
include!("../src/lib.rs");
#[cfg(all(test, astra_ui))]
include!("astra/native.rs");
