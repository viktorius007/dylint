# inconsistent_qualification

### What it does

Checks that a module's items are either imported or qualified with the module's path, but
not both.

### Why is this bad?

Mixing the two styles can lead to confusing code.

### Automatic fixes

When an in-scope name resolves to the same definition, the lint can suggest
shortening the path. For a supported item with a free name, it can extend a
private `use` declaration or add a local import, and shorten the paths together.
Findings that share
the same import carry the same complete edit.

Use `cargo dylint --fix --lib inconsistent_qualification` to apply
machine-applicable suggestions.

The lint skips paths that require qualification to preserve name resolution or
an existing import's lint expectations. It also skips paths that rely on a
conditional import outside their own configuration. It adds imports for
structs, enums, unions, type aliases, functions, constants, statics and modules
with a single namespace binding.

Suggestions inside macro arguments are machine-applicable when the lint
identifies the macro as coming from `core`, `std` or `alloc`. Other macro
arguments get suggestions marked `MaybeIncorrect` for manual review.

### Example

```rust
use std::env::var;
fn main() {
    assert_eq!(var("LD_PRELOAD"), Err(std::env::VarError::NotPresent));
}
```

Instead, either use:

```rust
use std::env::{var, VarError};
fn main() {
    assert_eq!(var("LD_PRELOAD"), Err(VarError::NotPresent));
}
```

Or use:

```rust
fn main() {
    assert_eq!(
        std::env::var("LD_PRELOAD"),
        Err(std::env::VarError::NotPresent)
    );
}
```
