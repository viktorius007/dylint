// run-rustfix
// rustfix-only-machine-applicable

use std::borrow::Borrow as Read;
use std::env::*;

fn main() {
    let _: &str = Read::<str>::borrow("");
    use values::read as get;

    let _ = var("PATH");
    let _ = get();
    let _: u32 = values::read();
    let _: &str = <String as std::borrow::Borrow<str>>::borrow(&String::new());
    let _ = std::env::VarError::NotPresent;
}

mod values {
    pub fn read() -> u32 {
        42
    }
}
