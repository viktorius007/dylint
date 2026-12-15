// With `impl_blocks_before_functions = true`, a module-level function is never asked to precede an
// `impl` block. Every other constraint still holds.

fn main() {}

struct Counter(u32);

impl Counter {
    fn bump(&mut self) {
        self.0 += 1;
    }

    // `get` calls `clamp`, so `clamp` must still follow `get` within the block.
    fn clamp(&self) -> u32 {
        self.0.min(10)
    }

    fn get(&self) -> u32 {
        self.clamp()
    }

    // `reset` calls `zero`, and an `impl` block may precede the function that it calls.
    fn reset(&mut self) {
        self.0 = zero();
    }
}

// `count` calls `Counter::bump`, yet it is not asked to precede the `impl` block.
fn count() -> u32 {
    let mut counter = Counter(0);
    counter.bump();
    first();
    counter.get()
}

// `count` calls `first` after `Counter::bump`, yet `first` is not asked to precede the block.
fn first() {}

// `uses_late` calls `late`, so `late` must still follow `uses_late`.
fn late() {}

fn uses_late() {
    late();
}

fn zero() -> u32 {
    0
}
