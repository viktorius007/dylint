// run-rustfix
// rustfix-only-machine-applicable

use core::fmt::{self, Arguments};

fn main() {
    let text: Arguments<'_> = format_args!("");
    let display = fmt::from_fn(|output| output.write_fmt(text));
    assert_eq!(display.to_string(), "");
}
