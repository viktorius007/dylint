// Each function in the ring reaches the others. No pair in the ring requires an order.

fn main() {
    first();
}

fn first() {
    second();
}

fn second() {
    third();
}

fn third() {
    first();
}
