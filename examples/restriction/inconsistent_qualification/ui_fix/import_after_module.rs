// run-rustfix
// rustfix-only-machine-applicable

mod fixture {}

use std::path;
use std::path::MAIN_SEPARATOR;

fn main() {
    let is_separator = char::is_whitespace;
    let _: &path::Path = "one".as_ref();
    let _: path::PathBuf = "two".into();
    assert!(path::is_separator(MAIN_SEPARATOR));
    assert!(!is_separator(MAIN_SEPARATOR));
}
