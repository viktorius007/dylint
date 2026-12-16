// run-rustfix
// rustfix-only-machine-applicable

mod braced {
    use std::env::{var, var_os};

    pub fn check() {
        let _: Result<String, std::env::VarError> = var("PATH");
        let _ = var_os("PATH");
    }
}

mod repeated {
    use std::path::{MAIN_SEPARATOR, MAIN_SEPARATOR_STR};

    pub fn check() {
        let _: &std::path::Path = "one".as_ref();
        let _: &std::path::Path = "two".as_ref();
        assert_eq!(MAIN_SEPARATOR.to_string(), MAIN_SEPARATOR_STR);
    }
}

mod distinct {
    use std::path::MAIN_SEPARATOR;

    pub fn check() {
        let _: &std::path::Path = "one".as_ref();
        let _: std::path::PathBuf = "two".into();
        assert_eq!(MAIN_SEPARATOR.to_string(), "/");
    }
}

mod module_import {
    use std::env;

    pub fn check() {
        let _: Result<String, std::env::VarError> = env::var("PATH");
    }
}

fn main() {
    braced::check();
    repeated::check();
    distinct::check();
    module_import::check();
}
