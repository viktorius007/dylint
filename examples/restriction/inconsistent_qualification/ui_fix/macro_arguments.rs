// run-rustfix
// rustfix-only-machine-applicable

#![warn(inconsistent_qualification)]

mod support {
    pub const VALUE: u8 = 7;
}
use support::VALUE;
macro_rules! value {
    ($name:ident) => {0};
    ($path:path) => {$path};
}
fn main() {
    let _ = VALUE;
    let actual = value!(support::VALUE);
    assert_eq!(actual, 7);
}
