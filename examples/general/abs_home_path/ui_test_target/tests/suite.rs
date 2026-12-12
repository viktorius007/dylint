// A test target without the libtest harness: its code is not in a `#[test]` function, and it
// should NOT trigger the lint.
fn main() {
    let _ = env!("CARGO_MANIFEST_DIR");
    let _ = env!("CARGO_TARGET_TMPDIR");
}
