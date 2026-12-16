// The call inside the closure belongs to `second`. It completes the recursive group
// with `first` and `third`, so the lint requires no order between those functions.

fn main() {
    first();
}

fn first() {
    second();
}

fn second() {
    let call_third = || third();
    call_third();
}

fn third() {
    first();
}
