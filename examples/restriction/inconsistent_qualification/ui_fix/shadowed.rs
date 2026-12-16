// run-rustfix
// rustfix-only-machine-applicable

use std::env::*;

fn read<VarError>(_: VarError) -> std::env::VarError {
    std::env::VarError::NotPresent
}

fn main() {
    let _ = var("PATH");
    let _ = read(());
    imported_qualifier::check();
}

mod imported_qualifier {
    use std::env as environment;
    use std::env::VarError;

    pub fn check() {
        let _: Option<VarError> = None;
        let _ = environment::VarError::NotPresent;
    }
}
