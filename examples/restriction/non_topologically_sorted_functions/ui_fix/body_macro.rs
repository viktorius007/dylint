// run-rustfix
// rustfix-only-machine-applicable
// compile-flags: -Dnon_topologically_sorted_functions

fn callee() -> bool {
    matches!(Some(1), Some(_))
}

fn main() {
    let _ = callee();
}
