// run-rustfix
// rustfix-only-machine-applicable
// compile-flags: -Dnon_topologically_sorted_functions

fn main() {
    S::caller();
}

struct S;

impl S {
    #[inline]
    fn callee() {} /* stays with callee */

    fn caller() {
        Self::callee();
    }
}
