// run-rustfix
// rustfix-only-machine-applicable

mod taken {
    use std::env::{var, var_os};

    struct VarError;

    pub fn check() {
        let _ = VarError;
        #[expect(inconsistent_qualification)]
        let _: Result<String, std::env::VarError> = var("PATH");
        let _ = var_os("PATH");
    }
}

mod grouped {
    use std::env::var_os;

    pub fn check() {
        #[expect(inconsistent_qualification)]
        let _ = std::env::var("PATH");
        let _ = var_os("PATH");
    }

    pub fn sibling() {
        let var = 1;
        assert_eq!(var, 1);
    }
}

fn main() {
    taken::check();
    grouped::check();
    grouped::sibling();
}
