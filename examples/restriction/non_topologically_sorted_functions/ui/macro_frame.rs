macro_rules! frame {
    () => {
        fn caller() {
            written();
        }
        fn leaf() {}
    };
}

fn main() {
    caller();
}
fn written() {
    leaf();
}

frame!();
