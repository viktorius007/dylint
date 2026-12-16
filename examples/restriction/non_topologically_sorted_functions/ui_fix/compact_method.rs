// run-rustfix
// rustfix-only-machine-applicable
// compile-flags: -Dnon_topologically_sorted_functions

fn main() { S::caller(); }

struct S;

impl S { fn callee() {} /* callee */ fn caller() { Self::callee(); } }
