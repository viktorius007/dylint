mod taken {
    use std::env::{var, var_os};

    struct VarError;

    pub fn check() {
        let _ = VarError;
        let _: Result<String, std::env::VarError> = var("PATH");
        let _ = var_os("PATH");
    }
}

fn main() {
    taken::check();
}
