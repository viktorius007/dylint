// run-rustfix
// rustfix-only-machine-applicable
// compile-flags: -Dnon_topologically_sorted_functions

pub struct Item;

impl Item {
    /// Checks the marker.
    #[doc = "Called by the entry point."]
    fn callee() {}

    pub fn separator() {
        #[derive(Clone, Copy)]
        struct Marker;

        let _ = Marker;
    }

    pub fn caller() {
        Self::callee();
    }
}

fn main() {}
