// run-rustfix
// rustfix-only-machine-applicable
// compile-flags: -Dnon_topologically_sorted_functions

fn helper() {}

#[test]
fn example() {
    helper();
}
