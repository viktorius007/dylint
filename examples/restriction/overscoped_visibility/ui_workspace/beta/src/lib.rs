//! The using crate.

use alpha::Port;

/// Uses `alpha` across the crate boundary.
pub fn run() -> u32 {
    alpha::reexported();
    alpha::first_reexport();
    alpha::second_reexport();
    m::caller();
    alpha::api() + alpha::make().0 + alpha::Config::new().used_field
}

/// Names `Port` only as a bound.
pub fn takes<T: Port>(_: &T) {}

mod m {
    /// Used only inside `m`: `pub(crate)` -> private.
    pub(crate) fn only_in_mod() {}

    /// Used from the crate root: stays `pub(crate)`.
    pub(crate) fn caller() {
        only_in_mod();
    }
}
