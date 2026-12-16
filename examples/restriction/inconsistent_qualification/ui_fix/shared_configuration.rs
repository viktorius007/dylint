// run-rustfix
// rustfix-only-machine-applicable

#![allow(unexpected_cfgs)]

#[cfg(not(alternate))]
mod enabled {
    use std::env::var;

    pub fn check() {
        let _ = var("PATH");
        assert_eq!(std::env::var("PATH"), var("PATH"));
    }
}

fn main() {
    enabled::check();
}
