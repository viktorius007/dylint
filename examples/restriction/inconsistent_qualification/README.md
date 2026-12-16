# inconsistent_qualification

### What it does

Checks paths where imports and qualified uses are mixed for items from the
same module. Functions are called through their parent module, as in
`env::var("LD_PRELOAD")` with `use std::env;`. Other items are imported
by their full path and used by their short name, as in
`VarError::NotPresent` with `use std::env::VarError;`.
A file that follows both conventions produces no finding.

### Why is this bad?

A module-qualified call shows where the function comes from. Direct imports keep
type and constant names short.

### Automatic fixes

For functions, the lint replaces direct imports and bare calls with a parent
module import and module-qualified calls. It reuses the module import when
one is already in scope. For other items, it can use an existing name or add
a rooted import alongside the existing imports and shorten the corresponding
paths. Findings that share an import carry the same complete edit.

Use `cargo dylint --fix --lib inconsistent_qualification` to apply
machine-applicable suggestions.

The lint skips paths that require qualification to preserve name resolution or
an existing import's lint expectations. It also skips paths that rely on a
conditional import outside their own configuration. It adds imports for
structs, enums, unions, type aliases, constants, statics and modules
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

The lint leaves this file alone because it follows both conventions.

```rust
use std::env::{self, VarError};

fn main() {
    assert_eq!(env::var("LD_PRELOAD"), Err(VarError::NotPresent));
}
```

Separate imports have the same result.

```rust
use std::env;
use std::env::VarError;

fn main() {
    assert_eq!(env::var("LD_PRELOAD"), Err(VarError::NotPresent));
}
```
