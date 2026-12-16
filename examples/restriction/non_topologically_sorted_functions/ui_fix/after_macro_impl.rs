// run-rustfix
// rustfix-only-machine-applicable
// compile-flags: -Dnon_topologically_sorted_functions

macro_rules! caller {
    () => {
        impl Item {
            fn caller() {
                callee();
            }
        }
    };
}

fn main() {
    Item::caller();
}

/// Used by the generated impl.
fn callee() {}

struct Item;

caller!() /* stays with the invocation */;
