// run-rustfix
// rustfix-only-machine-applicable

mod imported {
    use std::fs;
    use std::fs::metadata;
    use std::fs::remove_file;
    use std::fs::set_permissions;

    pub fn run() {
        let permissions = metadata("source").unwrap().permissions();
        fs::create_dir_all("directory").unwrap();
        fs::copy("source", "destination").unwrap();
        set_permissions("destination", permissions).unwrap();
        remove_file("destination").unwrap();
    }
}

mod full_path {
    use std::fs::metadata;

    pub fn run() {
        metadata("source").unwrap();
        std::fs::copy("source", "destination").unwrap();
    }
}

mod grouped {
    use std::fs::{File, metadata};

    pub fn run() {
        let _ = File::open("source").unwrap();
        metadata("source").unwrap();
        std::fs::copy("source", "destination").unwrap();
    }
}

mod structs {
    use std::path::PathBuf;

    pub fn run() {
        let _: PathBuf = "one".into();
        let _: &std::path::Path = "two".as_ref();
    }
}

fn main() {
    let _ = (imported::run, full_path::run, grouped::run, structs::run);
}
