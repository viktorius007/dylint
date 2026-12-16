// run-rustfix
// rustfix-only-machine-applicable

macro_rules! item {
    ($item:item) => {
        $item
    };
}

fn main() {
    caller();
}

fn callee() {}

item!(
    fn caller() {
        callee();
    }
);
