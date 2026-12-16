// run-rustfix
// rustfix-only-machine-applicable
// compile-flags: -Dnon_topologically_sorted_functions

struct LineWidth(usize);

/// Measures a line in bytes.
#[doc = "Used by header folding."]
impl LineWidth {
    const fn of(text: &str) -> Self {
        Self(text.len())
    }
}

#[derive(Clone, Copy)]
pub struct HeaderField;

impl HeaderField {
    pub fn folded(self) -> usize {
        let field = format!("{}:", self.spelling());
        LineWidth::of(&field).0
    }

    const fn spelling(self) -> &'static str {
        "Subject"
    }
}

fn main() {}
