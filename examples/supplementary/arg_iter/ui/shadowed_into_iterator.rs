mod shadowed {
    pub trait IntoIterator {}

    pub fn count(items: impl Iterator<Item = u32>) -> u32 {
        items.sum()
    }

    pub fn check(_: impl IntoIterator) {}
}

impl shadowed::IntoIterator for u32 {}

fn count<IntoIterator>(items: impl Iterator<Item = u32>, _other: IntoIterator) -> u32 {
    items.sum()
}

struct Counter<IntoIterator>(IntoIterator);

impl<IntoIterator> Counter<IntoIterator> {
    fn count(&self, items: impl Iterator<Item = u32>) -> u32 {
        items.sum()
    }
}

fn main() {
    assert_eq!(shadowed::count(std::iter::once(1)), 1);
    shadowed::check(1u32);
    assert_eq!(count(std::iter::once(2), ()), 2);
    assert_eq!(Counter(()).count(std::iter::once(3)), 3);
}
