// run-rustfix
// rustfix-only-machine-applicable

mod support {
    pub fn read() -> u8 {
        7
    }
}

mod tests {
    use super::support;

    pub fn check() {
        assert_eq!(nested::check(), 7);
    }

    mod nested {
        pub fn check() -> u8 {
            super::support::read()
        }
    }
}

fn main() {
    tests::check();
}
