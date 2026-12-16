#![crate_type = "lib"]

macro_rules! value { () => { 'a' }; }

pub fn a(recurse: bool) {
    let _: char = value!();
    if recurse {
        c(false);
        d(false);
    }
}

pub fn b(recurse: bool) {
    let _: char = value!();
    if recurse {
        d(false);
        c(false);
    }
}

macro_rules! value { () => { 1_u32 }; }

pub fn c(recurse: bool) {
    let _: u32 = value!();
    if recurse {
        b(false);
        a(false);
    }
}

pub fn d(recurse: bool) {
    let _: u32 = value!();
    if recurse {
        a(false);
        b(false);
    }
}
