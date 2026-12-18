#![feature(rustc_private)]
#![cfg_attr(dylint_lib = "general", allow(crate_wide_allow))]
#![cfg_attr(dylint_lib = "supplementary", allow(nonexistent_path_in_comment))]
#![warn(unused_extern_crates)]

extern crate rustc_attr_ir;
extern crate rustc_resolve;

use clippy_utils::diagnostics::span_lint;
use pulldown_cmark::{Options, Parser};
use rustc_attr_ir::{Attribute, AttributeKind};
use rustc_lint::{LateContext, LateLintPass};
use rustc_resolve::rustdoc::{DocFragment, add_doc_fragment, attrs_to_doc_fragments};
use std::path::{Path, PathBuf};

dylint_linting::declare_late_lint! {
    /// ### What it does
    ///
    /// Checks for doc comment links that refer to files outside of their source file's package.
    ///
    /// ### Why is this bad?
    ///
    /// Such links will be broken on [docs.rs], for example.
    ///
    /// ### Example
    ///
    /// ```rust
    /// //! [general-purpose lints]: ../../general
    /// ```
    ///
    /// Use instead:
    ///
    /// ```rust
    /// //! [general-purpose lints]: https://github.com/trailofbits/dylint/tree/master/examples/general
    /// ```
    ///
    /// [docs.rs]: https://docs.rs
    pub ESCAPING_DOC_LINK,
    Warn,
    "doc comment links that escape their packages"
}

impl<'tcx> LateLintPass<'tcx> for EscapingDocLink {
    fn check_attribute(&mut self, cx: &LateContext<'tcx>, attr: &'tcx Attribute) {
        let Attribute::Parsed(AttributeKind::DocComment { span, .. }) = attr else {
            return;
        };

        // Cargo sets this for each package it compiles, so no `cargo metadata` run is needed to
        // find the package the crate belongs to.
        let Some(manifest_dir) = std::env::var_os("CARGO_MANIFEST_DIR") else {
            return;
        };
        let manifest_dir = Path::new(&manifest_dir);

        let (fragments, _) = attrs_to_doc_fragments(std::iter::once((attr, None)), true);

        let doc = assemble_doc_fragments(fragments);

        let parser = Parser::new_ext(&doc, Options::all());

        for (_, link_def) in parser.reference_definitions().iter() {
            // smoelius: Heuristic to detect urls (`://`), intra-doc links (`::`), and
            // disambiguators (`@`). Is there a better way?
            if link_def.dest.contains("://")
                || link_def.dest.contains("::")
                || link_def.dest.contains('@')
            {
                continue;
            }

            let path = link_def
                .dest
                .rsplit_once('#')
                .map_or_else(|| link_def.dest.as_ref(), |(prefix, _)| prefix);

            let path = Path::new(path);

            let path = absolutize(manifest_dir, path, true);

            if path.exists() {
                if !path.starts_with(manifest_dir) {
                    span_lint(
                        cx,
                        ESCAPING_DOC_LINK,
                        *span,
                        "link refers to files outside of the package directory",
                    );
                }
            } else {
                span_lint(cx, ESCAPING_DOC_LINK, *span, "broken link");
            }
        }
    }
}

// smoelius: `assemble_doc_fragments` is based on code from Clippy's `doc-markdown` lint:
// https://github.com/rust-lang/rust-clippy/blob/e88a556124189e3ee23841238252b3831b3af966/clippy_lints/src/doc.rs#L483-L487
fn assemble_doc_fragments(fragments: impl IntoIterator<Item = DocFragment>) -> String {
    let mut doc = String::new();
    for fragment in fragments {
        add_doc_fragment(&mut doc, &fragment);
    }
    doc.pop();
    doc
}

fn absolutize(base: &Path, path: &Path, normalize: bool) -> PathBuf {
    if path.is_absolute() {
        assert!(path.starts_with(base));
        path.to_path_buf()
    } else {
        let path_buf = base.join(path);
        if normalize {
            cargo_util::paths::normalize_path(&path_buf)
        } else {
            path_buf
        }
    }
}

#[cfg_attr(dylint_lib = "general", allow(unnecessary_conversion_for_trait))]
#[test]
fn ui_absolute() {
    dylint_testing::ui_test(env!("CARGO_PKG_NAME"), "ui");
}

#[test]
fn ui_relative() {
    dylint_testing::ui_test(env!("CARGO_PKG_NAME"), "ui");
}
