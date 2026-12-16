fn main() {
    first(false);
}

fn first(recurse: bool) {
    if recurse {
        nested::bridge();
    }
}

fn second(recurse: bool) {
    if recurse {
        first(false);
    }
}

mod nested {
    pub(super) fn bridge() {
        super::second(false);
    }
}
