// run-rustfix
// rustfix-only-machine-applicable
// compile-flags: -Dnon_topologically_sorted_functions

struct S;

impl S {
    fn callee() {}
} /* stays with impl */

fn main() {
    S::callee();
}
