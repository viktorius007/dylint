# unreadable_cooked_string_literal

### What it does

Checks for cooked string literals that would be more readable with fewer escapes.
Specifically, the lint checks for a cooked string literal that:

- contains '\n' or '\"' not at the beginning or end of the literal
- contains no escaped characters besides '\n', '\"', or '\\'
- has no space or tab directly before a '\n' (the raw form would end a source line in
  whitespace, where it cannot be seen and a whitespace trim changes the string)

### Why is this bad?

Raw strings can make quotes and backslashes easier to read. A plain multiline string
suffices when only line breaks need unescaping. The lint omits the fix if no readable
spelling satisfies Clippy’s raw string lints.

### Example

```rust
println!("fn main() {{\n    println!(\"Hello, world!\");\n}}");
```

Use instead:

```rust
println!(r#"fn main() {{
    println!("Hello, world!");
}}"#);
```
