// A bench target without the libtest harness should NOT trigger the lint either.
fn main() {
    let _ = env!("CARGO_MANIFEST_DIR");
    let _ = env!("CARGO_TARGET_TMPDIR");
}
