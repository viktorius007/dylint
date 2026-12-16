// run-rustfix
// rustfix-only-machine-applicable

mod shorten {
    use std::env::var;

    pub fn check() {
        #[expect(inconsistent_qualification)]
        let _ = std::env::var("PATH");
        let _ = var("PATH");
    }
}

mod grouped {
    use std::env::{var_os, vars_os};

    pub fn check() {
        #[expect(inconsistent_qualification)]
        let _ = std::env::var("PATH");
        let _ = var_os("PATH");
        let _ = vars_os();
    }
}

fn main() {
    shorten::check();
    grouped::check();
}
