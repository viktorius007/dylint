// run-rustfix
// rustfix-only-machine-applicable

fn bridge() {
    one();
    two();
    three();
    four();
}

fn one() {}

fn two() {}

fn three() {}

fn four() {}

fn main() {
    bridge();
}
