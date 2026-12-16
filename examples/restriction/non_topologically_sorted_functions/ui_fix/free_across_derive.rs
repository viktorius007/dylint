// run-rustfix
// rustfix-only-machine-applicable
// compile-flags: -Dnon_topologically_sorted_functions

/// Checks the marker.
#[doc = "Called by the entry point."]
fn callee() {}

#[derive(Clone, Copy)]
struct Marker;

fn main() {
    let _ = Marker;
    callee();
}
