# inconsistent_qualification

### What it does

Checks that a module's items are either imported or qualified with the module's path, but
not both.

### Why is this bad?

Mixing the two styles can lead to confusing code.

### Automatic fixes

When an in-scope name resolves to the same definition, the lint can suggest
shortening the path. Use `cargo dylint --fix --lib inconsistent_qualification`
to apply machine-applicable suggestions.

A finding has no automatic fix if shortening the path requires an additional
import, resolves to a different or ambiguous name, can leave an imported
qualifier unused, can leave an unused-import expectation unfulfilled, or still
leaves inconsistent qualification. Re-exports may affect which paths the lint
reports.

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
