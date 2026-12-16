// run-rustfix
// rustfix-only-machine-applicable

fn first(recurse: bool) {
    if recurse {
        second(false);
    }
}

fn second(recurse: bool) {
    if recurse {
        first(false);
    }
}

fn main() {
    middle();
}

fn middle() {
    leaf();
}

fn leaf() {}
