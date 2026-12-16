#![feature(rustc_private)]
#![warn(unused_extern_crates)]

extern crate rustc_ast;
extern crate rustc_errors;
extern crate rustc_span;

use clippy_utils::{diagnostics::span_lint_and_then, source::snippet_opt};
use regex::Regex;
use rustc_ast::{Expr, ExprKind, token::LitKind};
use rustc_errors::Applicability;
use rustc_lint::{EarlyContext, EarlyLintPass};
use rustc_span::Span;
use std::sync::LazyLock;

dylint_linting::declare_early_lint! {
    /// ### What it does
    ///
    /// Checks for cooked string literals that would be more readable with fewer escapes.
    /// Specifically, the lint checks for a cooked string literal that:
    ///
    /// - contains '\n' or '\"' not at the beginning or end of the literal
    /// - contains no escaped characters besides '\n', '\"', or '\\'
    /// - has no space or tab directly before a '\n' (the raw form would end a source line in
    ///   whitespace, where it cannot be seen and a whitespace trim changes the string)
    ///
    /// ### Why is this bad?
    ///
    /// Raw strings can make quotes and backslashes easier to read. A plain multiline string
    /// suffices when only line breaks need unescaping. The lint omits the fix if no readable
    /// spelling satisfies Clippy’s raw string lints.
    ///
    /// ### Example
    ///
    /// ```rust
    /// println!("fn main() {{\n    println!(\"Hello, world!\");\n}}");
    /// ```
    ///
    /// Use instead:
    ///
    /// ```rust
    /// println!(r#"fn main() {{
    ///     println!("Hello, world!");
    /// }}"#);
    /// ```
    pub UNREADABLE_COOKED_STRING_LITERAL,
    Warn,
    "cooked string literals that would be more readable as raw string literals"
}

#[cfg_attr(
    dylint_lib = "unreadable_cooked_string_literal",
    allow(unreadable_cooked_string_literal)
)]
#[test]
fn sanity() {
    assert_eq!(
        "fn main() {{\n    println!(\"Hello, world!\");\n}}",
        r#"fn main() {{
    println!("Hello, world!");
}}"#
    );
}

impl EarlyLintPass for UnreadableCookedStringLiteral {
    fn check_expr(&mut self, cx: &EarlyContext<'_>, expr: &Expr) {
        match &expr.kind {
            ExprKind::Lit(lit) if lit.kind == LitKind::Str => check_literal(cx, expr.span),
            ExprKind::FormatArgs(args)
                if args.is_source_literal && args.uncooked_fmt_str.0 == LitKind::Str =>
            {
                check_literal(cx, args.span);
            }
            _ => {}
        }
    }
}

fn check_literal(cx: &EarlyContext<'_>, span: Span) {
    // Use the source text to preserve escapes and doubled format-string braces.
    if let Some(s) = snippet_opt(cx, span)
        && let Some(s) = s.strip_prefix('"').and_then(|s| s.strip_suffix('"'))
        && let chars = escaped_chars(s).collect::<Vec<_>>()
        && chars
            .iter()
            .any(|&(i, x)| b"n\"".contains(&x) && i != 0 && i != s.len() - 2)
        && chars.iter().all(|&(_, x)| b"n\"\\".contains(&x))
        && let s_unescaped = unescape(s, chars)
        && !ends_a_line_in_whitespace(&s_unescaped)
    {
        span_lint_and_then(
            cx,
            UNREADABLE_COOKED_STRING_LITERAL,
            span,
            "cooked string literal that would be more readable raw",
            |diag| {
                if let Some(suggestion) = readable_literal(&s_unescaped) {
                    diag.span_suggestion(span, "use", suggestion, Applicability::MachineApplicable);
                }
            },
        );
    }
}

fn readable_literal(value: &str) -> Option<String> {
    if !value.contains(['\\', '"']) {
        return Some(format!(r#""{value}""#));
    }

    if let Some(n_hashes) = required_hashes(value) {
        return Some(format!(r#"r{:#>n_hashes$}"{value}"{:#>n_hashes$}"#, "", ""));
    }

    // A cooked spelling with escaped quotes only at the ends still clears the lint.
    let inner = value.strip_prefix('"').unwrap_or(value);
    let inner = inner.strip_suffix('"').unwrap_or(inner);
    if inner.contains('"') {
        return None;
    }

    let escaped = value.replace('\\', r"\\").replace('"', r#"\""#);
    Some(format!(r#""{escaped}""#))
}

fn escaped_chars(s: &str) -> impl Iterator<Item = (usize, u8)> {
    let mut bytes = s.bytes().enumerate();
    std::iter::from_fn(move || {
        while let Some((i, x)) = bytes.next() {
            if x == b'\\' {
                return bytes.next().map(|(_, escaped)| (i, escaped));
            }
        }
        None
    })
}

fn unescape(s: &str, iter: impl IntoIterator<Item = (usize, u8)>) -> String {
    let mut buf = String::new();
    let mut end = 0;
    for (i, x) in iter {
        buf.push_str(&s[end..i]);
        buf.push(match x {
            b'n' => '\n',
            b'"' => '\"',
            b'\\' => '\\',
            _ => panic!("unexpected char: {:?}", x as char),
        });
        end = i + 2;
    }
    buf.push_str(&s[end..]);
    buf
}

/// Whether a line other than the last ends in a space or a tab. The last line is followed by the
/// closing quote, so whitespace there stays visible.
fn ends_a_line_in_whitespace(s_unescaped: &str) -> bool {
    s_unescaped
        .split('\n')
        .rev()
        .skip(1)
        .any(|line| line.ends_with([' ', '\t']))
}

static RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r##""#*"##).unwrap());

fn required_hashes(value: &str) -> Option<usize> {
    let mut required = 0;
    let mut clippy_required = 0;
    let mut consumed = None;
    for delimiter in RE.find_iter(value) {
        // Each match includes the quote and the hashes it would need to escape.
        required = required.max(delimiter.len());
        // Clippy's hash scan consumes the byte that ends each run, even if it is another quote.
        if consumed != Some(delimiter.start()) {
            clippy_required = clippy_required.max(delimiter.len());
            consumed = Some(delimiter.end());
        }
    }
    (required <= usize::from(u8::MAX) && required == clippy_required).then_some(required)
}

#[test]
fn unescape_backslashes() {
    #[rustfmt::skip]
    const CASES: &[(&str, &str)] = &[
        (r"a\\n b", r"a\n b"),
        (r"a\\\n b", r"a\
 b"),
        (r"a\\\\n b", r"a\\n b"),
        (r"é\\n b", r"é\n b"),
        (r"é\\\n b", r"é\
 b"),
        (r"é\\\\n b", r"é\\n b"),
        (r#"a\\\" b"#, r#"a\" b"#),
    ];
    for &(source, expected) in CASES {
        assert_eq!(expected, unescape(source, escaped_chars(source)));
    }
}

#[test]
fn whitespace_before_a_line_break() {
    const CASES: &[(&str, bool)] = &[
        ("a \nb", true),
        ("a\t\nb", true),
        ("a\n \nb", true),
        ("a\nb ", false),
        ("a\n b", false),
        ("a b", false),
    ];
    for &(unescaped, expected) in CASES {
        assert_eq!(
            expected,
            ends_a_line_in_whitespace(unescaped),
            "{unescaped:?}"
        );
    }
}

#[test]
fn ui() {
    dylint_testing::ui_test(env!("CARGO_PKG_NAME"), "ui");
}
