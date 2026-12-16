// run-rustfix
// rustfix-only-machine-applicable

struct Printer(&'static str);

impl Printer {
    fn print(&self, items: impl Iterator<Item = u32>) {
        for item in items {
            println!("{}{item}", self.0);
        }
    }
}

fn main() {
    Printer("item: ").print(std::iter::once(1).chain(std::iter::once(2)));
}
