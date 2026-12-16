// run-rustfix
// rustfix-only-machine-applicable
// compile-flags: -Dnon_topologically_sorted_functions

fn answer() -> u32 {
    line!()
}

fn main() {
    let _ = answer();
}
