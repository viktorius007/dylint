// run-rustfix
// rustfix-only-machine-applicable

fn hint(items: impl Iterator<Item = u32>) -> (usize, Option<usize>) {
    items.size_hint()
}

fn main() {
    assert_eq!(hint(std::iter::once(1)), (1, Some(1)));
}
