# env_literal

### What it does

Checks for environment variables referred to with string literals.

### Why is this bad?

A typo in the string literal will result in a runtime error, not a compile time error.

### Example

```rust
let _ = std::env::var("RUSTFLAGS");
unsafe {
    std::env::remove_var("RUSTFALGS"); // Oops
}
```

Use instead:

```rust
mod environment {
    pub struct Variable(&'static str);
    pub struct Value(String);
    impl Variable {
        pub fn read(&self) -> Result<Value, std::env::VarError> {
            std::env::var(self.0).map(Value)
        }
    }
    pub const RUSTFLAGS: Variable = Variable("RUSTFLAGS");
}
let _ = environment::RUSTFLAGS.read();
```
