# nonexistent_path_in_comment

### What it does

This lint checks code comments, including line comments (`//`), block comments (`/*...*/`),
and doc comments, for references to files in the repository. When a referenced file does not
exist, the lint emits a warning.

Text is treated as a reference if it contains a `/` and one of the following holds:

- it ends in a source file extension (e.g., `.rs` or `.toml`)
- it starts with `./` or `../`, and has at least two `/`
- it has at least two `/`, and its first two components name an existing directory

A reference is resolved against the source file's directory and each of that directory's
ancestors, up to the root of the Git repository. A reference that is the tail of a path in
the repository (e.g., `b/c.rs` for `a/b/c.rs`) is also considered to exist.

### Why is this bad?

References to nonexistent files in comments can be misleading:

- They clutter the code with outdated or inaccurate references.
- They may cause confusion among developers who are trying to trace implementation details
  or documentation.

### Known problems

- A reference to a file in another repository is flagged. The lint is reported on the item
  the comment belongs to, so it can be silenced there with `#[expect(..)]`.
- URLs, absolute paths, paths with a versioned component (e.g., `regex-1.13.0/src/lib.rs`),
  and paths with a placeholder component (`foo`, `bar`, `baz`, or a single letter) are
  ignored.
- Cargo does not rerun the lint when a referenced file is removed but the crate is
  unchanged.

### Example

```
// See ../nonexistent/path/file.rs for implementation details
```

Use instead:

```
// See ../actual/path/file.rs for implementation details
```
