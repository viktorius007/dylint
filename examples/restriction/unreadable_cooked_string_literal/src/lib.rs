#![feature(rustc_private)]
#![warn(unused_extern_crates)]

extern crate rustc_ast;
extern crate rustc_errors;
extern crate rustc_span;

use clippy_utils::{diagnostics::span_lint_and_sugg, source::snippet_opt};
use regex::Regex;
use rustc_ast::{Expr, ExprKind, token::LitKind};
use rustc_errors::Applicability;
use rustc_lint::{EarlyContext, EarlyLintPass};
use rustc_span::Span;
use std::sync::LazyLock;

dylint_linting::declare_early_lint! {
    /// ### What it does
    ///
    /// Checks for cooked string literals that would be more readable as raw string literals.
    /// Specifically, the lint checks for a cooked string literal that:
    ///
    /// - contains '\n' or '\"' not at the beginning or end of the literal
    /// - contains no escaped characters besides '\n', '\"', or '\\'
    /// - has no space or tab directly before a '\n' (the raw form would end a source line in
    ///   whitespace, where it cannot be seen and a whitespace trim changes the string)
    ///
    /// ### Why is this bad?
    ///
    /// Such literals are more readable as raw string literals.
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
        let n_hashes = required_hashes(&s_unescaped);
        span_lint_and_sugg(
            cx,
            UNREADABLE_COOKED_STRING_LITERAL,
            span,
            r"cooked string literal that would be more readable raw",
            r"use",
            format!(r#"r{:#>n_hashes$}"{s_unescaped}"{:#>n_hashes$}"#, "", ""),
            Applicability::MachineApplicable,
        );
    }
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

fn required_hashes(s_unescaped: &str) -> usize {
    #[allow(clippy::len_zero)]
    RE.captures_iter(s_unescaped)
        .map(|caps| {
            assert_eq!(1, caps.len());
            let cap = &caps[0];
            // smoelius: 1 for the quote. Note that the full length of the capture is returned,
            // which is one more than the number of hashes. The maximum of all such values is the
            // required hashes.
            assert!(1 <= cap.len());
            cap.len()
        })
        .max()
        .unwrap_or_default()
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
