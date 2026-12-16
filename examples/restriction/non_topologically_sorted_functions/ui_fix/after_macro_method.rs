// run-rustfix
// rustfix-only-machine-applicable
// compile-flags: -Dnon_topologically_sorted_functions

macro_rules! caller {
    () => {
        fn caller() {
            Self::callee();
        }
    };
}

fn main() {
    Item::caller();
}

struct Item;

impl Item {
    #[doc = "Used by the generated method."]
    fn callee() {}

    caller!();
}
