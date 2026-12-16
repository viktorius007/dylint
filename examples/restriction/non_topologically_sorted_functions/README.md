# non_topologically_sorted_functions

### What it does

It enforces a relative order among module-level functions and associated functions and
methods in `impl` blocks. Callers must precede their module-local callees. Functions called
by the same caller should appear in call order. When requirements form a cycle, the lint drops
every requirement inside the cycle. Each `impl` block moves as one unit in its module, and methods
can move within their own `impl` block. Functions that reach each other through calls can appear in
any relative order. Calls through other modules count toward that group.

### Why is this bad?

Without a certain order, it can be difficult to navigate through the module's functions.

### Example

```rust
fn bar() {}

fn foo() {
    bar();
}
```

Use instead:

```rust
fn foo() {
    bar();
}

fn bar() {}
```

### Applying fixes

Run `cargo dylint --fix --lib non_topologically_sorted_functions` again while it
continues to move items. Overlapping moves can take more than one run. When the
lint asks you to move an item by hand, it leaves the source alone because it
cannot verify that the move preserves the item's meaning.

### Configuration

- `check_test_functions: bool` (default `false`): Include functions marked with `#[test]` in
  the ordering checks.
- `impl_blocks_before_functions: bool` (default `false`): Drop every constraint that would
  put a module-level function before an `impl` block. Set this when another rule already
  places all `impl` blocks before all module-level functions, as Clippy's
  `arbitrary_source_item_ordering` does with its default module item groupings. Without
  it, a module-level function that calls a method of a type defined in the same module
  cannot satisfy both rules.

### Known problems

- While the lint may seem strict, its rules do not completely dictate the order of a
  module's functions. Judgement must often be exercised to address the lint's warnings.
- Calls through trait methods may not constrain the position of their concrete
  implementation.
