// run-rustfix
// rustfix-only-machine-applicable

mod tests {
    use fixtures::read;

    mod fixtures {
        pub fn read() -> u8 {
            7
        }
    }

    mod nested {
        use crate::tests;

        pub fn check() -> u8 {
            tests::read()
        }
    }

    pub fn check() {
        assert_eq!(nested::check(), 7);
    }
}

fn main() {
    tests::check();
}
