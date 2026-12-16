trait Printer {
    fn print(&self, items: impl Iterator<Item = u32>);
}

struct LinePrinter;

impl Printer for LinePrinter {
    fn print(&self, items: impl Iterator<Item = u32>) {
        for item in items {
            println!("{item}");
        }
    }
}

fn main() {
    LinePrinter.print(std::iter::once(1).chain(std::iter::once(2)));
}
