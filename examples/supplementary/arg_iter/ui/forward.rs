// run-rustfix
// rustfix-only-machine-applicable

fn consume(items: impl IntoIterator<Item = u32>) -> u32 {
    items.into_iter().sum()
}

fn forward(items: impl Iterator<Item = u32>) -> u32 {
    consume(items)
}

fn main() {
    assert_eq!(forward(std::iter::once(1).chain(std::iter::once(2))), 3);
}
