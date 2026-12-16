mod imported_bound {
    use std::iter::Iterator;

    pub fn count(items: impl Iterator<Item = u32>) -> u32 {
        items.sum()
    }
}

fn same_type<I: Iterator<Item = u32>>(first: I, second: I) -> u32 {
    first.sum::<u32>() + second.sum::<u32>()
}

fn drop_order(mut items: impl Iterator<Item = u32>, _other: String) -> Option<u32> {
    items.next()
}

fn main() {
    assert_eq!(imported_bound::count(std::iter::once(1)), 1);
    assert_eq!(same_type(std::iter::once(1), std::iter::once(2)), 3);
    assert_eq!(drop_order(std::iter::once(1), String::new()), Some(1));
}
