// run-rustfix
// rustfix-only-machine-applicable

fn first_two(mut items: impl Iterator<Item = u32>) -> (Option<u32>, Option<u32>) {
    (items.next(), items.next())
}

fn main() {
    assert_eq!(first_two(std::iter::once(1).chain(std::iter::once(2))), (Some(1), Some(2)));
}
