mod normal {
    use std::fs::{self, File};

    pub fn run() {
        let _ = File::open("source").unwrap();
        let _ = fs::read("source").unwrap();
    }
}

mod taken {
    use std::fs::metadata;

    mod fs {
        pub const FLAG: u8 = 1;
    }

    pub fn run() {
        let _ = fs::FLAG;
        let _ = metadata("source").unwrap();
        let _ = std::fs::copy("source", "destination").unwrap();
    }
}

mod bare_only {
    use std::fs::{metadata, read};

    pub fn run() {
        let _ = metadata("source").unwrap();
        let _ = read("source").unwrap();
    }
}

mod referenced {
    use std::fs;
    use std::fs::metadata;

    pub mod nested {
        use super::metadata;

        pub fn run() {
            metadata("source").unwrap();
        }
    }

    pub fn run() {
        metadata("source").unwrap();
        fs::copy("source", "destination").unwrap();
        nested::run();
    }
}

fn main() {
    let _ = (normal::run, taken::run, bare_only::run, referenced::run);
}
