// run-rustfix
// rustfix-only-machine-applicable
// compile-flags: -Dnon_topologically_sorted_functions

fn callee() {} /* stays with callee */

fn main() {
    callee();
}
