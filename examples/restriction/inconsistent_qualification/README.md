# inconsistent_qualification

### What it does

Checks that a module's items are either imported or qualified with the module's path, but
not both.

### Why is this bad?

Mixing the two styles can lead to confusing code.

### Automatic fixes

When an in-scope name resolves to the same definition, the lint can suggest
shortening the path. For a supported item with a free name, it can extend a
private `use` declaration and shorten the paths together. Findings that share
the same import carry the same complete edit.

Use `cargo dylint --fix --lib inconsistent_qualification` to apply
machine-applicable suggestions.

The lint leaves the diagnostic without a fix when it cannot establish that the
shorter paths resolve to the same definitions, that the edit preserves existing
uses and lint expectations, and that it resolves the inconsistent qualification.
In particular, the lint only adds imports for structs, enums, unions, type
aliases, functions, constants, statics and modules with a single namespace binding. Glob imports, attributes
and re-exports can affect whether the lint can extend an import.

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
