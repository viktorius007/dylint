// run-rustfix
// rustfix-only-machine-applicable

struct S;

fn main() {
    S::caller();
}

// This comment belongs to the impl.
/// Documentation for the impl.
impl S {
    fn caller() {
        Self::callee();
    }

    // This comment belongs to the callee.
    /// Documentation for the callee.
    #[inline] // Applies to the callee.
    fn callee() {}
}
