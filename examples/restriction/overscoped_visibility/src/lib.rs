#![feature(rustc_private)]
#![warn(unused_extern_crates)]

extern crate rustc_abi;
extern crate rustc_ast;
extern crate rustc_attr_ir;
extern crate rustc_errors;
extern crate rustc_hir;
extern crate rustc_lint;
extern crate rustc_middle;
extern crate rustc_session;
extern crate rustc_span;

mod collect;
mod docs;
mod expectations;
mod facts;
mod report;
mod solve;

use rustc_lint::{LateContext, LateLintPass, LintStore};
use rustc_session::Session;
use rustc_span::{SourceFileHash, SourceFileHashAlgorithm, Symbol};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

dylint_linting::dylint_library!();

/// `collect` or `report`; any other value, or none, turns the lint off.
const PHASE_VAR: &str = "OVERSCOPED_VISIBILITY_PHASE";
/// Overrides the facts directory.
const DIR_VAR: &str = "OVERSCOPED_VISIBILITY_DIR";

dylint_linting::declare_lint! {
    /// ### What it does
    ///
    /// Checks for declarations whose visibility is wider than every use of them in the workspace
    /// requires: an item, an inherent associated item, a field or a `use` that is `pub` though no
    /// other crate of the workspace uses it, or `pub(crate)`, `pub(super)` or `pub(in ..)` though
    /// every use is inside a narrower module. Each finding names the narrowest visibility that
    /// the uses allow.
    ///
    /// ### Why is this bad?
    ///
    /// A visibility is a claim about who may depend on a declaration. A claim wider than the
    /// uses hides the real dependency structure and lets new dependencies grow unnoticed.
    /// rustc's `unreachable_pub` covers a `pub` that no path from the crate root reaches; this
    /// lint also covers a `pub` the crate exports but no other workspace crate uses.
    ///
    /// ### How to run
    ///
    /// One rustc session sees one crate, never the crates that depend on it. So the lint runs
    /// as two passes over the whole workspace with the same arguments:
    ///
    /// ```sh
    /// OVERSCOPED_VISIBILITY_PHASE=collect cargo dylint --all -- --all-targets --all-features
    /// OVERSCOPED_VISIBILITY_PHASE=report cargo dylint --all -- --all-targets --all-features
    /// ```
    ///
    /// Without `OVERSCOPED_VISIBILITY_PHASE` the lint does nothing. `collect` writes what each
    /// session declares and uses under the target directory (`OVERSCOPED_VISIBILITY_DIR`
    /// overrides it). `report` reports only when the facts cover every target of the workspace,
    /// in every mode `--all-targets` builds it in, with all features, and no source file changed
    /// since; otherwise it reports nothing and warns once per session.
    ///
    /// ### Known problems
    ///
    /// - Uses that no `--all-targets --all-features` build of this host compiles are invisible:
    ///   code under another `cfg`, and doctests, which the lint approximates by name.
    /// - A visibility written inside a macro is not reported.
    /// - Findings are coupled: a binding and the `use` that re-exports it, and the leaves of one
    ///   `use` statement, narrow together.
    /// - The lint keeps a visibility it cannot narrow without another workspace lint at deny
    ///   rejecting the result: `private_interfaces`, `private_bounds`, `unnameable_types`,
    ///   `unreachable_pub`, `dead_code`, `unused_imports`, `unconditional_recursion`,
    ///   `unfulfilled_lint_expectations`, `rustdoc::private_intra_doc_links` and Clippy's
    ///   `partial_pub_fields`.
    ///
    /// ### Example
    ///
    /// ```rust
    /// // crate `a`; no other crate of the workspace calls `helper`
    /// pub fn api() {
    ///     helper();
    /// }
    /// pub fn helper() {}
    /// ```
    ///
    /// Use instead:
    ///
    /// ```rust
    /// pub fn api() {
    ///     helper();
    /// }
    /// fn helper() {}
    /// ```
    pub OVERSCOPED_VISIBILITY,
    Warn,
    "a visibility wider than its uses across the workspace require"
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Collect,
    Report,
}

#[allow(clippy::no_mangle_with_rust_abi)]
#[unsafe(no_mangle)]
pub fn register_lints(sess: &Session, lint_store: &mut LintStore) {
    dylint_linting::init_config(sess);
    lint_store.register_lints(&[OVERSCOPED_VISIBILITY]);
    let raw = std::env::var(PHASE_VAR).ok();
    sess.env_depinfo.lock().insert((
        Symbol::intern(PHASE_VAR),
        raw.as_deref().map(Symbol::intern),
    ));
    sess.env_depinfo.lock().insert((
        Symbol::intern(DIR_VAR),
        std::env::var(DIR_VAR).ok().as_deref().map(Symbol::intern),
    ));
    let phase = match raw.as_deref() {
        Some("collect") => Phase::Collect,
        Some("report") => Phase::Report,
        _ => return,
    };
    let Ok(workspace) = std::env::current_dir() else {
        return;
    };
    let dir = facts::facts_dir(sess.io.output_dir.as_deref(), &workspace);
    let metadata = if phase == Phase::Report {
        facts::workspace(&workspace)
    } else {
        None
    };
    let context = Context {
        phase,
        dir,
        workspace,
        metadata: Arc::new(metadata),
    };
    if phase == Phase::Report {
        report::register_depinfo(sess, &context);
    }
    let expectations = Arc::new(Mutex::new(expectations::Expectations::default()));
    let early_expectations = Arc::clone(&expectations);
    lint_store.register_early_lint_pass(Box::new(move || {
        Box::new(expectations::Pass(Arc::clone(&early_expectations)))
    }));
    lint_store.register_late_lint_pass(Box::new(move |_| {
        Box::new(Pass {
            context: context.clone(),
            collector: collect::Collector::default(),
            expectations: Arc::clone(&expectations),
        })
    }));
}

#[derive(Clone)]
struct Context {
    phase: Phase,
    /// `None` when no target directory was found: the lint then reports nothing.
    dir: Option<PathBuf>,
    workspace: PathBuf,
    /// The targets of the workspace, for the report's completeness check.
    metadata: Arc<Option<facts::Workspace>>,
}

struct Pass {
    context: Context,
    collector: collect::Collector,
    expectations: Arc<Mutex<expectations::Expectations>>,
}

dylint_linting::impl_lint_pass!(Pass => [OVERSCOPED_VISIBILITY]);

impl<'tcx> LateLintPass<'tcx> for Pass {
    fn check_path(
        &mut self,
        cx: &LateContext<'tcx>,
        path: &rustc_hir::Path<'tcx>,
        hir_id: rustc_hir::HirId,
    ) {
        if self.context.phase == Phase::Collect {
            self.collector.path(cx, path, hir_id);
        }
    }

    fn check_item(&mut self, cx: &LateContext<'tcx>, item: &'tcx rustc_hir::Item<'tcx>) {
        if self.context.phase == Phase::Collect {
            self.collector.macro_path(cx, item.span, item.hir_id());
        }
    }

    fn check_expr(&mut self, cx: &LateContext<'tcx>, expr: &'tcx rustc_hir::Expr<'tcx>) {
        if self.context.phase == Phase::Collect {
            self.collector.expr(cx, expr);
        }
    }

    fn check_pat(&mut self, cx: &LateContext<'tcx>, pat: &'tcx rustc_hir::Pat<'tcx>) {
        if self.context.phase == Phase::Collect {
            self.collector.pat(cx, pat);
        }
    }

    fn check_crate_post(&mut self, cx: &LateContext<'tcx>) {
        let Some(dir) = &self.context.dir else {
            if self.context.phase == Phase::Report {
                cx.tcx.dcx().warn(
                    "`overscoped_visibility` found no target directory for its facts and reports nothing",
                );
            }
            return;
        };
        match self.context.phase {
            Phase::Collect => self
                .collector
                .finish(cx, dir, &self.expectations.lock().unwrap()),
            Phase::Report => report::report(cx, dir, &self.context),
        }
    }
}

/// The hash of the file at `path` with the algorithm `like` was computed with, in the same
/// display form, or `None` when the file cannot be read.
fn hash_file(path: &Path, like: &str) -> Option<String> {
    let algorithm = match like.split('=').next()? {
        "md5" => SourceFileHashAlgorithm::Md5,
        "sha1" => SourceFileHashAlgorithm::Sha1,
        "sha256" => SourceFileHashAlgorithm::Sha256,
        "blake3" => SourceFileHashAlgorithm::Blake3,
        _ => return None,
    };
    let bytes = std::fs::read(path).ok()?;
    Some(SourceFileHash::new_in_memory(algorithm, bytes).to_string())
}

// Each test writes only inside its own temporary directory.
#[cfg_attr(dylint_lib = "general", allow(non_thread_safe_call_in_test))]
#[cfg(test)]
mod test {
    use dylint_internal::CommandExt;
    use std::{
        collections::BTreeSet,
        path::{Path, PathBuf},
        process::Command,
    };

    /// The findings the two passes make over `ui_workspace`: each declaration that a comment
    /// there marks as narrowing, and nothing else.
    const EXPECTED: &[&str] = &[
        "`Local` is `pub` but its uses need only `private`",
        "`a` is `pub` but its uses need only `private`",
        "`deep` is `pub` but its uses need only `pub(crate)`",
        "`helper` is `pub` but its uses need only `private`",
        "`id` is `pub` but its uses need only `private`",
        "`inner` is `pub` but its uses need only `private`",
        "`leaf` is `pub(crate)` but its uses need only `pub(super)`",
        "`only_in_mod` is `pub(crate)` but its uses need only `private`",
        "`plain` is `pub` but its uses need only `pub(crate)`",
        "`sub` is `pub(crate)` but its uses need only `private`",
    ];

    const REPORTS_NOTHING: &str = "`overscoped_visibility` reports nothing for";

    /// A copy of `ui_workspace`, so that the passes and the edits leave the source tree alone.
    fn workspace() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("ui_workspace");
        copy(
            Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/ui_workspace")),
            &root,
        );
        (temp, root)
    }

    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                if entry.file_name() != "target" {
                    copy(&entry.path(), &target);
                }
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }

    /// Runs one pass; returns the lint's findings and whether it said it reports nothing.
    fn pass(root: &Path, phase: &str, packages: &[&str]) -> (BTreeSet<String>, bool) {
        let cargo_dylint = dylint_internal::testing::cargo_dylint().unwrap();
        let mut command = Command::new(cargo_dylint);
        command
            .current_dir(root)
            .env(super::PHASE_VAR, phase)
            .env_remove(super::DIR_VAR)
            .args(["dylint", "--path", env!("CARGO_MANIFEST_DIR")]);
        if packages.is_empty() {
            command.arg("--workspace");
        }
        for package in packages {
            command.args(["--package", package]);
        }
        command.args(["--", "--all-targets", "--all-features"]);
        let output = command.logged_output(false).unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        let findings = stderr
            .lines()
            .filter_map(|line| line.strip_prefix("warning: "))
            .filter(|line| line.contains(" but its uses need only "))
            .map(str::to_owned)
            .collect();
        (findings, stderr.contains(REPORTS_NOTHING))
    }

    fn expected() -> BTreeSet<String> {
        EXPECTED.iter().map(|&line| line.to_owned()).collect()
    }

    #[test]
    fn inert_without_phase() {
        let (_temp, root) = workspace();
        let (findings, nothing) = pass(&root, "", &[]);
        assert!(findings.is_empty() && !nothing);
    }

    #[test]
    fn full_then_stale() {
        let (_temp, root) = workspace();
        let (findings, _) = pass(&root, "collect", &[]);
        assert!(findings.is_empty());
        let (findings, nothing) = pass(&root, "report", &[]);
        assert_eq!(findings, expected());
        assert!(!nothing);

        // An edit after the collect pass: every session reports nothing, even those Cargo
        // would otherwise replay from its cache.
        let lib = root.join("alpha/src/lib.rs");
        let text = std::fs::read_to_string(&lib).unwrap();
        std::fs::write(&lib, format!("{text}\n/// Added.\npub fn added() {{}}\n")).unwrap();
        let (findings, nothing) = pass(&root, "report", &[]);
        assert!(findings.is_empty(), "{findings:?}");
        assert!(nothing);

        // Collecting again makes the facts current.
        pass(&root, "collect", &[]);
        let (findings, nothing) = pass(&root, "report", &[]);
        assert!(!nothing);
        assert_eq!(findings, expected());
    }

    #[test]
    fn partial() {
        let (_temp, root) = workspace();
        pass(&root, "collect", &["alpha"]);
        let (findings, nothing) = pass(&root, "report", &[]);
        assert!(findings.is_empty(), "{findings:?}");
        assert!(nothing);
    }
}
