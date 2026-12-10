# overscoped_visibility

### What it does

Checks for declarations whose visibility is wider than every use of them in the workspace
requires: an item, an inherent associated item, a field or a `use` that is `pub` though no
other crate of the workspace uses it, or `pub(crate)`, `pub(super)` or `pub(in ..)` though
every use is inside a narrower module. Each finding names the narrowest visibility that
the uses allow.

### Why is this bad?

A visibility is a claim about who may depend on a declaration. A claim wider than the
uses hides the real dependency structure and lets new dependencies grow unnoticed.
rustc's `unreachable_pub` covers a `pub` that no path from the crate root reaches; this
lint also covers a `pub` the crate exports but no other workspace crate uses.

### How to run

One rustc session sees one crate, never the crates that depend on it. So the lint runs
as two passes over the whole workspace with the same arguments:

```sh
OVERSCOPED_VISIBILITY_PHASE=collect cargo dylint --all -- --all-targets --all-features
OVERSCOPED_VISIBILITY_PHASE=report cargo dylint --all -- --all-targets --all-features
```

Without `OVERSCOPED_VISIBILITY_PHASE` the lint does nothing. `collect` writes what each
session declares and uses under the target directory (`OVERSCOPED_VISIBILITY_DIR`
overrides it). `report` reports only when the facts cover every target of the workspace,
in every mode `--all-targets` builds it in, with all features, and no source file changed
since; otherwise it reports nothing and warns once per session.

### Known problems

- Uses that no `--all-targets --all-features` build of this host compiles are invisible:
  code under another `cfg`, and doctests, which the lint approximates by name.
- A visibility written inside a macro is not reported.
- Findings are coupled: a binding and the `use` that re-exports it, and the leaves of one
  `use` statement, narrow together.
- The lint keeps a visibility it cannot narrow without another workspace lint at deny
  rejecting the result: `private_interfaces`, `private_bounds`, `unnameable_types`,
  `unreachable_pub`, `dead_code`, `unused_imports`, `unconditional_recursion`,
  `unfulfilled_lint_expectations`, `rustdoc::private_intra_doc_links` and Clippy's
  `partial_pub_fields`.

### Example

```rust
// crate `a`; no other crate of the workspace calls `helper`
pub fn api() {
    helper();
}
pub fn helper() {}
```

Use instead:

```rust
pub fn api() {
    helper();
}
fn helper() {}
```
