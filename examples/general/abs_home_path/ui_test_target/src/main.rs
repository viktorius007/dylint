fn main() {
    // This should trigger the lint: the binary ships.
    let _ = env!("CARGO_MANIFEST_DIR");
}
