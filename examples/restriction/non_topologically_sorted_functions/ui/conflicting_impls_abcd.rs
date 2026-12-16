#![crate_type = "lib"]

pub struct A;
pub struct B;
pub struct C;
pub struct D;

macro_rules! value { () => { 'a' }; }

impl A {
    pub fn input() {}

    pub fn output() {
        let _: char = value!();
        C::input();
        D::input();
    }
}

impl B {
    pub fn input() {}

    pub fn output() {
        let _: char = value!();
        D::input();
        C::input();
    }
}

macro_rules! value { () => { 1_u32 }; }

impl C {
    pub fn input() {}

    pub fn output() {
        let _: u32 = value!();
        B::input();
        A::input();
    }
}

impl D {
    pub fn input() {}

    pub fn output() {
        let _: u32 = value!();
        A::input();
        B::input();
    }
}
