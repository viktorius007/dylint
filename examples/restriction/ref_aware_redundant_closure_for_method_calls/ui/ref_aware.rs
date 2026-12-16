// run-rustfix
// rustfix-only-machine-applicable

#![deny(unused_qualifications)]

use std::{
    cell::Cell,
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
    drop_order();
    shadowed_projection::check();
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

struct DropOrder<'a>(&'a Cell<bool>);

impl DropOrder<'_> {
    fn read(&self) -> bool {
        self.0.get()
    }
}

impl Drop for DropOrder<'_> {
    fn drop(&mut self) {
        self.0.set(true);
    }
}

fn drop_order() {
    let dropped = Cell::new(false);
    let actual = (
        Some(DropOrder(&dropped)).map(|value| value.read()),
        dropped.get(),
    );
    assert_eq!(actual, (Some(false), true));

    #[cfg_attr(
        dylint_lib = "ref_aware_redundant_closure_for_method_calls",
        expect(ref_aware_redundant_closure_for_method_calls)
    )]
    let _ = Some(DropOrder(&dropped)).map(|value| value.read());
}

mod shadowed_projection {
    #[derive(Clone, Copy)]
    struct Value(u32);

    impl Value {
        fn read(&self) -> u32 {
            self.0
        }
    }

    trait ByValue {
        fn as_ref(self) -> Option<&'static Value>;
    }

    impl ByValue for Option<Value> {
        fn as_ref(self) -> Option<&'static Value> {
            None
        }
    }

    pub fn check() {
        let actual = Some(Value(1)).map(|value| value.read());
        assert_eq!(actual, Some(1));
        assert!(Some(Value(1)).as_ref().is_none());
    }
}
