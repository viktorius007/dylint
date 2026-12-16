// run-rustfix
// rustfix-only-machine-applicable

fn one() {}

fn two() {}

fn three() {}

fn four() {}

fn main() {
    bridge();
}

fn bridge() {
    one();
    two();
    three();
    four();
}
