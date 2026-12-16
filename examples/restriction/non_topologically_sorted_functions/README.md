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

Run `cargo dylint --fix --lib non_topologically_sorted_functions` to apply the
available moves for functions, methods, and whole impl blocks. The fix carries
the item's attributes and attached comments. A move can cross derived impls
and carry ordinary macro invocations with the item. When an invocation
generates a single function or impl at the relevant scope, the move can use
the end of the invocation as its destination.

Run the lint again after applying fixes. A move can expose a new ordering
violation, so even one initial finding can take several runs to clear.

Some findings need manual attention. Textual macro bindings can change name
resolution across the move. Macro-generated items and source loaded by multiple
modules can lack a single written order that satisfies the lint.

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

### Source locations and file contents

Moving items changes source positions. For example, a
`#[track_caller]` function that returns
`std::panic::Location::caller().line()` can return a different line
number when its caller moves. This also applies to `line!`, `column!`,
panic locations and debug information. Moving `#[test]` functions can change
the test listing order.

The source file's bytes can change. For example, a constant that compares a
fixed byte of `include_bytes!("main.rs")` with the first letter of a function
name can fail after the functions are reordered. The same applies to
`include_str!` used to read the edited file.
