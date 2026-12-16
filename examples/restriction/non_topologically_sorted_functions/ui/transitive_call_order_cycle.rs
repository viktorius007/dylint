// Regression test for issue #2012. Call order proposes `fourth < second`.
// Direct calls propose `second < third < fourth`. None of these three
// requirements can survive the resulting cycle.

fn main() {
    fourth();
    second();
}

fn fourth() {}

fn third() {
    fourth();
}

fn second() {
    third();
}
