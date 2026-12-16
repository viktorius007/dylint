// run-rustfix
// rustfix-only-machine-applicable

mod shorten {
    use std::env::VarError;

    pub fn check() {
        #[expect(inconsistent_qualification)]
        let _ = std::env::VarError::NotPresent;
        let _ = VarError::NotPresent;
    }
}

mod grouped {
    use std::path::{MAIN_SEPARATOR, MAIN_SEPARATOR_STR};

    pub fn check() {
        #[expect(inconsistent_qualification)]
        let _: &std::path::Path = "file".as_ref();
        let _ = (MAIN_SEPARATOR, MAIN_SEPARATOR_STR);
    }
}

fn main() {
    shorten::check();
    grouped::check();
}
