// run-rustfix
// rustfix-only-machine-applicable
// compile-flags: -Dnon_topologically_sorted_functions

macro_rules! callers {
    () => {
        fn first() {
            callee();
        }

        fn second() {}
    };
}

macro_rules! items {
    ($item:item) => { $item };
}

fn main() {
    first();
    second();
}

fn callee() {}

items!(callers!();) /* stays with the invocation */;
