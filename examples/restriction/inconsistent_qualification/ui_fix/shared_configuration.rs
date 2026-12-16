// run-rustfix
// rustfix-only-machine-applicable

#![allow(unexpected_cfgs)]

#[cfg(not(alternate))]
mod enabled {
    use std::env::VarError;

    pub fn check() {
        let _ = VarError::NotPresent;
        assert_eq!(std::env::VarError::NotPresent, VarError::NotPresent);
    }
}

fn main() {
    enabled::check();
}
