// run-rustfix
// rustfix-only-machine-applicable

struct S;

// This comment belongs to the impl.
/// Documentation for the impl.
impl S {
    // This comment belongs to the callee.
    /// Documentation for the callee.
    #[inline] // Applies to the callee.
    fn callee() {}

    fn caller() {
        Self::callee();
    }
}

fn main() {
    S::caller();
}
