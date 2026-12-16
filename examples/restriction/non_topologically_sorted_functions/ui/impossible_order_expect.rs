#![expect(non_topologically_sorted_functions, reason = "the written order is fixed")]

// compile-flags: --edition=2024
#[path = "macro_frame.rs"]
mod macro_frame;

#[path = "../ui_fix/shared_module.rs"]
mod shared_module;

fn main() {}
