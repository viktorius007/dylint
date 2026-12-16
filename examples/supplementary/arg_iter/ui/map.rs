// run-rustfix
// rustfix-only-machine-applicable

fn increment(items: impl Iterator<Item = u32>) -> Vec<u32> {
    items.map(|item| item + 1).collect()
}

fn main() {
    assert_eq!(increment(std::iter::once(1).chain(std::iter::once(2))), [2, 3]);
}
