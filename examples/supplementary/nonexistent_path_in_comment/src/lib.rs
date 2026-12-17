#![feature(rustc_private)]
#![cfg_attr(dylint_lib = "general", allow(crate_wide_allow))]
#![cfg_attr(dylint_lib = "supplementary", allow(nonexistent_path_in_comment))]
#![warn(unused_extern_crates)]

extern crate rustc_hir;
extern crate rustc_lexer;
extern crate rustc_middle;
extern crate rustc_span;

use clippy_utils::diagnostics::span_lint_hir_and_then;
use regex::Regex;
use rustc_hir::{
    CRATE_HIR_ID, FieldDef, HirId, ImplItem, Item, ItemKind, TraitItem, Variant,
    intravisit::{
        Visitor, walk_field_def, walk_impl_item, walk_item, walk_trait_item, walk_variant,
    },
};
use rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};
use rustc_lint::{LateContext, LateLintPass};
use rustc_middle::{hir::nested_filter, ty::TyCtxt};
use rustc_span::{BytePos, FileName, Span, SyntaxContext};
use std::{
    cell::OnceCell,
    mem,
    path::{Path, PathBuf},
    process::Command,
    sync::LazyLock,
};

dylint_linting::declare_late_lint! {
    /// ### What it does
    ///
    /// This lint checks code comments, including line comments (`//`), block comments (`/*...*/`),
    /// and doc comments, for references to files in the repository. When a referenced file does not
    /// exist, the lint emits a warning.
    ///
    /// Text is treated as a reference if it contains a `/` and one of the following holds:
    ///
    /// - it ends in a source file extension (e.g., `.rs` or `.toml`)
    /// - it starts with `./` or `../`, and has at least two `/`
    /// - it has at least two `/`, and its first two components name an existing directory
    ///
    /// A reference is resolved against the source file's directory and each of that directory's
    /// ancestors, up to the root of the Git repository. A reference that is the tail of a path in
    /// the repository (e.g., `b/c.rs` for `a/b/c.rs`) is also considered to exist.
    ///
    /// ### Why is this bad?
    ///
    /// References to nonexistent files in comments can be misleading:
    ///
    /// - They clutter the code with outdated or inaccurate references.
    /// - They may cause confusion among developers who are trying to trace implementation details
    ///   or documentation.
    ///
    /// ### Known problems
    ///
    /// - A reference to a file in another repository is flagged. The lint is reported on the item
    ///   the comment belongs to, so it can be silenced there with `#[expect(..)]`.
    /// - URLs, absolute paths, paths with a versioned component (e.g., `regex-1.13.0/src/lib.rs`),
    ///   and paths with a placeholder component (`foo`, `bar`, `baz`, or a single letter) are
    ///   ignored.
    /// - Cargo does not rerun the lint when a referenced file is removed but the crate is
    ///   unchanged.
    ///
    /// ### Example
    ///
    /// ```
    /// // See ../nonexistent/path/file.rs for implementation details
    /// ```
    ///
    /// Use instead:
    ///
    /// ```
    /// // See ../actual/path/file.rs for implementation details
    /// ```
    pub NONEXISTENT_PATH_IN_COMMENT,
    Warn,
    "file paths in comments that do not exist"
}

const SOURCE_EXTENSIONS: &[&str] = &[
    "c", "go", "h", "html", "js", "json", "lock", "md", "py", "rs", "sh", "sql", "stderr", "toml",
    "ts", "txt", "yaml", "yml",
];

static PATH_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[-./\w:]+").unwrap());

static PLACEHOLDER_REGEX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(foo|bar|baz|[A-Za-z])\d*(\.\w+)?$").unwrap());

static VERSIONED_REGEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-\d+\.\d+\.\d+").unwrap());

impl<'tcx> LateLintPass<'tcx> for NonexistentPathInComment {
    fn check_crate(&mut self, cx: &LateContext<'tcx>) {
        let nodes = Nodes::collect(cx.tcx);
        let repository = OnceCell::new();

        for file in cx.tcx.sess.source_map().files().iter() {
            let FileName::Real(filename) = &file.name else {
                continue;
            };
            let (Some(content), Some(path)) = (file.src.as_ref(), filename.local_path()) else {
                continue;
            };
            // Files read by `include_str!` are also in the source map.
            if path.extension().is_none_or(|extension| extension != "rs") {
                continue;
            }
            let Some(base_dir) = path.parent().and_then(|parent| parent.canonicalize().ok()) else {
                continue;
            };

            for comment in comments(content) {
                for (offset, reference) in references(comment.text) {
                    let repository = repository.get_or_init(|| Repository::containing(&base_dir));
                    if !repository.is_missing(&base_dir, reference) {
                        continue;
                    }
                    let lo = file.start_pos + byte_pos(comment.start + offset);
                    let span = Span::new(
                        lo,
                        lo + byte_pos(reference.len()),
                        SyntaxContext::root(),
                        None,
                    );
                    let next_code = comment.next_code.map(|next| NextCode {
                        pos: file.start_pos + byte_pos(next.pos),
                        is_attribute: next.is_attribute,
                    });
                    span_lint_hir_and_then(
                        cx,
                        NONEXISTENT_PATH_IN_COMMENT,
                        nodes.owner(lo, next_code),
                        span,
                        "referenced path does not exist",
                        |diag| {
                            diag.help("verify the path is correct or remove the reference");
                        },
                    );
                }
            }
        }
    }
}

#[allow(clippy::cast_possible_truncation)]
const fn byte_pos(offset: usize) -> BytePos {
    BytePos(offset as u32)
}

struct Comment<'a> {
    start: usize,
    text: &'a str,
    /// The code following the comment, if the comment is not preceded by code on the same line.
    next_code: Option<NextCode<usize>>,
}

#[derive(Clone, Copy)]
struct NextCode<T> {
    pos: T,
    is_attribute: bool,
}

/// Tokenizes `content` so that "//" and "/*" inside string literals are not mistaken for comments.
fn comments(content: &str) -> Vec<Comment<'_>> {
    let mut comments = Vec::<Comment<'_>>::new();
    // Index of the first comment whose following code has not been seen.
    let mut pending = 0;
    let mut line_has_code = false;
    let mut trailing = Vec::new();
    let mut end = 0;
    for token in tokenize(content, FrontmatterAllowed::Yes) {
        let start = end;
        end += token.len as usize;
        let text_end = match token.kind {
            TokenKind::Whitespace => {
                if content[start..end].contains('\n') {
                    line_has_code = false;
                }
                continue;
            }
            TokenKind::LineComment { .. } => end,
            TokenKind::BlockComment { terminated, .. } => {
                if terminated {
                    end - 2
                } else {
                    end
                }
            }
            kind => {
                for (comment, trailing) in
                    comments[pending..].iter_mut().zip(mem::take(&mut trailing))
                {
                    if !trailing {
                        comment.next_code = Some(NextCode {
                            pos: start,
                            is_attribute: matches!(kind, TokenKind::Pound),
                        });
                    }
                }
                pending = comments.len();
                line_has_code = true;
                continue;
            }
        };
        comments.push(Comment {
            start: start + 2,
            text: &content[start + 2..text_end],
            next_code: None,
        });
        trailing.push(line_has_code);
    }
    comments
}

/// Returns the substrings of `text` that are spelled like a path, along with their offsets.
fn references(text: &str) -> impl Iterator<Item = (usize, &str)> {
    PATH_REGEX.find_iter(text).filter_map(|found| {
        // A colon precedes the path in, e.g., `HEAD^:src/lib.rs`.
        let mut reference = found.as_str().trim_start_matches(':');
        let start = found.end() - reference.len();

        // The match is the rest of something that is not relative to the repository, e.g.,
        // `~/.config` or `${HOME}/.config`.
        if text[..found.start()].ends_with(['~', '$', '}', '>', '*', '@', ')', ']']) {
            return None;
        }

        // smoelius: Strip line and column references.
        let last_slash = reference.rfind('/')?;
        if let Some(index) = reference[last_slash..].find(':') {
            reference = &reference[..last_slash + index];
        } else if text[found.end()..].starts_with(['<', '{', '*', '$', '[']) {
            // The last component is a pattern, e.g., `src/<name>.rs`.
            reference = &reference[..last_slash];
        }

        reference = reference.trim_end_matches(['.', '/', '-']);

        if reference.starts_with('/')
            || reference.contains("//")
            || !reference.contains('/')
            || VERSIONED_REGEX.is_match(reference)
            || reference
                .split('/')
                .any(|component| PLACEHOLDER_REGEX.is_match(component))
        {
            return None;
        }

        Some((start, reference))
    })
}

struct Repository {
    root: Option<PathBuf>,
    files: Vec<String>,
}

impl Repository {
    fn containing(dir: &Path) -> Self {
        let root = git(dir, &["rev-parse", "--show-toplevel"])
            .map(|stdout| PathBuf::from(stdout.trim_end_matches('\n')));
        let files = root
            .as_deref()
            .and_then(|root| {
                git(
                    root,
                    &[
                        "ls-files",
                        "-z",
                        "--cached",
                        "--others",
                        "--exclude-standard",
                    ],
                )
            })
            .map_or_else(Vec::new, |stdout| {
                stdout.split_terminator('\0').map(String::from).collect()
            });
        Self { root, files }
    }

    fn is_missing(&self, base_dir: &Path, reference: &str) -> bool {
        self.is_reference(base_dir, reference)
            && !self.resolves(base_dir, reference)
            && !self.is_tail(reference)
    }

    fn is_reference(&self, base_dir: &Path, reference: &str) -> bool {
        if Path::new(reference)
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| SOURCE_EXTENSIONS.contains(&extension))
        {
            return true;
        }
        let mut separators = reference.match_indices('/').map(|(index, _)| index);
        let (Some(_), Some(second)) = (separators.next(), separators.next()) else {
            return false;
        };
        reference.starts_with("./")
            || reference.starts_with("../")
            || self.resolves(base_dir, &reference[..second])
    }

    fn resolves(&self, base_dir: &Path, reference: &str) -> bool {
        for dir in base_dir.ancestors() {
            if dir.join(reference).exists() {
                return true;
            }
            if self.root.as_deref() == Some(dir) {
                break;
            }
        }
        false
    }

    fn is_tail(&self, reference: &str) -> bool {
        let file_suffix = format!("/{reference}");
        let dir_infix = format!("/{reference}/");
        self.files.iter().any(|file| {
            let file = format!("/{file}");
            (file.ends_with(&file_suffix) || file.contains(&dir_infix))
                // The index can list a file that was removed from the working tree.
                && self
                    .root
                    .as_deref()
                    .is_some_and(|root| root.join(&file[1..]).exists())
        })
    }
}

#[allow(clippy::disallowed_methods)]
fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        // These are set when the lint is run from a Git hook.
        .env_remove("GIT_DIR")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_WORK_TREE")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

/// The nodes on which the lint can be silenced.
struct Nodes<'tcx> {
    tcx: TyCtxt<'tcx>,
    nodes: Vec<(Span, HirId)>,
}

impl<'tcx> Nodes<'tcx> {
    fn collect(tcx: TyCtxt<'tcx>) -> Self {
        let mut nodes = Self {
            tcx,
            nodes: Vec::new(),
        };
        tcx.hir_walk_toplevel_module(&mut nodes);
        nodes
    }

    fn push(&mut self, span: Span, hir_id: HirId) {
        if !span.from_expansion() {
            self.nodes.push((span, hir_id));
        }
    }

    /// Returns the node a comment at `pos` documents or, if there is no such node, the innermost
    /// node that contains the comment.
    fn owner(&self, pos: BytePos, next_code: Option<NextCode<BytePos>>) -> HirId {
        let enclosing = self
            .nodes
            .iter()
            .filter(|(span, _)| span.lo() <= pos && pos < span.hi())
            .min_by_key(|(span, _)| span.hi() - span.lo());
        let documented = next_code.and_then(|next| {
            self.nodes
                .iter()
                .filter(|(span, _)| {
                    if next.is_attribute {
                        next.pos <= span.lo()
                    } else {
                        next.pos == span.lo()
                    }
                })
                .filter(|(span, _)| enclosing.is_none_or(|(outer, _)| span.hi() <= outer.hi()))
                .min_by_key(|(span, _)| span.lo())
        });
        documented
            .or(enclosing)
            .map_or(CRATE_HIR_ID, |&(_, hir_id)| hir_id)
    }
}

impl<'tcx> Visitor<'tcx> for Nodes<'tcx> {
    type NestedFilter = nested_filter::All;

    fn maybe_tcx(&mut self) -> Self::MaybeTyCtxt {
        self.tcx
    }

    fn visit_item(&mut self, item: &'tcx Item<'tcx>) {
        self.push(item.span, item.hir_id());
        if let ItemKind::Mod(_, module) = item.kind {
            self.push(module.spans.inner_span, item.hir_id());
        }
        walk_item(self, item);
    }

    fn visit_impl_item(&mut self, item: &'tcx ImplItem<'tcx>) {
        self.push(item.span, item.hir_id());
        walk_impl_item(self, item);
    }

    fn visit_trait_item(&mut self, item: &'tcx TraitItem<'tcx>) {
        self.push(item.span, item.hir_id());
        walk_trait_item(self, item);
    }

    fn visit_variant(&mut self, variant: &'tcx Variant<'tcx>) {
        self.push(variant.span, variant.hir_id);
        walk_variant(self, variant);
    }

    fn visit_field_def(&mut self, field: &'tcx FieldDef<'tcx>) {
        self.push(field.span, field.hir_id);
        walk_field_def(self, field);
    }
}

#[test]
fn ui() {
    dylint_testing::ui_test(env!("CARGO_PKG_NAME"), "ui");
}
