// run-rustfix
// rustfix-only-machine-applicable

#[path = "."]
mod forward {
    #[path = "auxiliary/shared_order.rs"]
    pub mod shared;
    use shared::{a as start, b as finish};
}

#[path = "."]
mod reverse {
    #[path = "auxiliary/../auxiliary/shared_order.rs"]
    pub mod shared;
    use shared::{a as finish, b as start};
}

fn main() {
    forward::shared::caller();
    reverse::shared::caller();
}
