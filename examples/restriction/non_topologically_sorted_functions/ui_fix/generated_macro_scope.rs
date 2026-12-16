// run-rustfix
// rustfix-only-machine-applicable

macro_rules! value {
    () => { 'a' };
}

macro_rules! shadow {
    () => {
        macro_rules! value {
            () => { 1_u32 };
        }
    };
}

fn callee() -> char {
    value!()
}

shadow!();

fn main() {
    let _: char = callee();
}
