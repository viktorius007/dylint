#![allow(unexpected_cfgs)]

mod intended {
    pub fn choose() -> u8 {
        1
    }
}

#[cfg(alternate)]
mod other {
    pub fn choose() -> u8 {
        2
    }
}

#[cfg_attr(all(), cfg(not(alternate)))]
use intended::choose;
#[cfg(alternate)]
use other::choose;

fn main() {
    let _ = choose();
    assert_eq!(intended::choose(), 1);
}
