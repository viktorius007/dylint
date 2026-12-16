// run-rustfix
// rustfix-only-machine-applicable

macro_rules! value {
    () => { 'a' };
}

fn callee() -> char {
    value!()
}

macro_rules! value {
    () => { 1_u32 };
}

fn main() {
    let _: char = callee();
    let _: u32 = value!();
}
