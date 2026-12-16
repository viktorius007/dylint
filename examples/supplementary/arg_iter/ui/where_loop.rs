// run-rustfix
// rustfix-only-machine-applicable

fn print<I>(items: I)
where
    I: std::iter::Iterator<Item = u32>,
{
    for item in items {
        println!("{item}");
    }
}

fn main() {
    print(std::iter::once(1).chain(std::iter::once(2)));
}
