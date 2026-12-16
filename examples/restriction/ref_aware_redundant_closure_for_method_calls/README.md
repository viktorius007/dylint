# ref_aware_redundant_closure_for_method_calls

### What it does

This lint reports closures passed to [`Option`]'s `map` or `and_then` when a
method can replace the closure. It uses `as_ref`, `as_mut`, or `copied` where
appropriate and offers an automatic edit with a method path that resolves at
the call site.

The lint leaves a closure alone if the edit could change what method is
called, what gets changed, or when a value is dropped. It also leaves the
closure alone when it cannot establish that the method path will compile.

### Example

```rust
use std::time::Duration;

Some(Duration::from_secs(2)).map(|duration| duration.as_secs());
```

Use instead:

```rust
use std::time::Duration;

Some(Duration::from_secs(2)).as_ref().map(Duration::as_secs);
```

[`Option`]: https://doc.rust-lang.org/std/option/enum.Option.html
