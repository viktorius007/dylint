// run-rustfix
// rustfix-only-machine-applicable

fn print<'a>(items: impl Iterator<Item = &'a str>) {
    for item in items {
        println!("{item}");
    }
}

fn main() {
    print(std::iter::once("a"));
}
