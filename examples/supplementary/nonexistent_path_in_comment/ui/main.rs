// This path does not exist
// See ../nonexistent/path/file.rs

// This path should exist
// See ../src/lib.rs

/* This is a block comment with a nonexistent path
   See ../another/nonexistent/path/file.go
*/

// Single dot path that does exist
// ./main.rs

// Single dot path that does not exist
// The span ./ido/not/exist.rs only points to the path

// Workspace root path that does exist
// nonexistent_path_in_comment/Cargo.toml

// Negative test: urls
// This is a url: https://github.com/trailofbits/dylint

// Nonexistent path with line and column reference
// See ../nonexistent/path/file.rs:1:1

// Don't strip back to a colon before the last slash
// See ../nonexistent:directory:with:colons/file.rs:1:1

// Negative test: existing path with line and column reference
// See ../src/lib.rs:1:1

// Negative test: comment markers inside string literals
const STRING: &str = "// See ../nonexistent/path/file.rs";
const BYTE_STRING: &[u8] = b"// See ../nonexistent/path/file.rs";
const RAW_STRING: &str = r"/* See ../nonexistent/path/file.rs */";
const JSON: &str = include_str!("string.json");

// Negative test: prose, rather than a path
// The create/update/delete and start/stop/pause verbs, and the goal/req rules

// Negative test: URL paths and paths outside of the repository
// `/.well-known/nonexistent/file.json`, `~/.config/nonexistent/live.toml`, and
// `<git-common-dir>/nonexistent/file.toml`

// Negative test: a path in a Git revision
// `HEAD^:nonexistent_path_in_comment/Cargo.toml`

// Negative test: placeholders and versioned packages
// `foo/tests.rs`, `src/foo/bar.rs`, `a/b.rs`, and `regex-1.13.0/src/nonexistent.rs`

// Negative test: the tail of a path that exists elsewhere in the repository
// nonexistent_path_in_comment/ui/main.rs and env_literal/src/lib.rs

// One separator suffices when there is a source file extension
// See sqlite/nonexistent.rs::function and sqlite/nonexistent.rs::delete_*

// A pattern's directory must exist
// See ../src/nonexistent/<name>.rs and ../ui/<name>.rs

/// See `sqlite/nonexistent.rs`.
struct Documented;

/// See `sqlite/nonexistent.rs`.
#[expect(nonexistent_path_in_comment)]
#[derive(Clone)]
struct Silenced {
    /// See `sqlite/nonexistent.rs`.
    _field: u8,
}

struct SilencedField {
    /// See `sqlite/nonexistent.rs`.
    #[expect(nonexistent_path_in_comment)]
    _silenced: u8,
    /// See `sqlite/nonexistent.rs`.
    _flagged: u8,
}

#[expect(nonexistent_path_in_comment)]
fn silenced() {
    // See sqlite/nonexistent.rs
}

mod inner {
    #![expect(nonexistent_path_in_comment)]
    //! See `sqlite/nonexistent.rs`.
}

fn main() {
    let _ = (STRING, BYTE_STRING, RAW_STRING, JSON);
}
