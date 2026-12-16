// run-rustfix
// rustfix-only-machine-applicable
// compile-flags: -Dnon_topologically_sorted_functions

struct Item;

macro_rules! methods {
    () => {
        impl Item {
            fn first() {}
        }

        fn second() {}
    };
}

// Defines both callees.
methods!() /* stays with the invocation */;

fn main() {
    Item::first();
    second();
}
