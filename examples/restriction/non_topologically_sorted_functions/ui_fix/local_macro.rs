// run-rustfix
// rustfix-only-machine-applicable
// compile-flags: -Dnon_topologically_sorted_functions

fn callee() -> char {
    macro_rules! value {
        () => { 'a' };
    }
    value!()
}

fn main() {
    let _: char = callee();
}
