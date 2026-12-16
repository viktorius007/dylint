// run-rustfix
// rustfix-only-machine-applicable

#![deny(unused_qualifications)]

use std::{
    ops::{Deref, DerefMut},
    path::Path,
    time::Duration,
};

struct DerefMutExample<T> {
    value: T,
}

impl<T> Deref for DerefMutExample<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.value
    }
}

impl<T> DerefMut for DerefMutExample<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.value
    }
}

fn main() {
    descriptors::tests::length_constraint();
    let _ = Some(Duration::from_secs(2)).map(|duration| duration.as_secs());
    let _ = std::fs::read_dir(Path::new("."))
        .ok()
        .and_then(|mut entries| entries.next())
        .unwrap()
        .unwrap();
    let _ = Some(String::from("a")).map(|s| s.is_empty());
    let _ = Some(String::from("a")).map(|s| s.to_uppercase());
    let _ = Some(DerefMutExample { value: 'a' }).map(|mut x| x.make_ascii_uppercase());

    let _ = "a".chars().peekable().peek().map(|c| c.is_uppercase());

    // negative test: `Iterator`
    let _ = [String::from("a")].into_iter().map(|s| s.is_empty());

    // negative test: `Result`
    let _ = Path::new(".")
        .metadata()
        .and_then(|metadata| metadata.modified());
}

mod vocabulary {
    #[derive(Clone, Copy)]
    pub struct LengthConstraint;

    impl LengthConstraint {
        pub fn max_len(&self) -> usize {
            42
        }

        pub fn default_value<T: Default>(&self) -> T {
            T::default()
        }
    }
}

mod descriptors {
    pub mod tests {
        pub fn length_constraint() {
            let length =
                Some(crate::vocabulary::LengthConstraint).map(|constraint| constraint.max_len());
            assert_eq!(length, Some(42));
            let _ = Some(crate::vocabulary::LengthConstraint)
                .map(|constraint| constraint.default_value::<u32>());
        }
    }
}
