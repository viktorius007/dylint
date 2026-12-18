#![feature(rustc_private)]
#![warn(unused_extern_crates)]

extern crate rustc_ast;
extern crate rustc_attr_ir;
extern crate rustc_errors;
extern crate rustc_hir;
extern crate rustc_lint;
extern crate rustc_middle;
extern crate rustc_session;
extern crate rustc_span;

use clippy_utils::{
    diagnostics::{span_lint_and_then, span_lint_hir_and_then},
    in_automatically_derived,
    paths::{PathNS, lookup_path},
};
use rustc_ast::{
    MacCall,
    token::TokenKind,
    tokenstream::{TokenStream, TokenTree},
};
use rustc_attr_ir::{Attribute, AttributeKind};
use rustc_errors::Applicability;
use rustc_hir::{
    Block, ExprKind, HirId, Item, ItemId, ItemKind, Node, OwnerNode, Pat, PatKind, Path,
    PathSegment, StmtKind, UseKind, UsePath, UseTree,
    def::{DefKind, Namespace, Res},
    def_id::{CRATE_DEF_ID, DefId, LocalDefId, LocalModId},
};
use rustc_lint::{
    EarlyContext, EarlyLintPass, LateContext, LateLintPass, LintContext, LintStore,
    builtin::UNUSED_IMPORTS,
};
use rustc_middle::ty::TyCtxt;
use rustc_session::Session;
use rustc_span::{
    BytePos, Ident, Span, Symbol,
    hygiene::{AstPass, ExpnKind},
    symbol::kw,
};
use std::{
    cmp::Ordering,
    collections::{BTreeSet, HashMap, HashSet},
    iter::successors,
    sync::{Arc, Mutex},
};

dylint_linting::__maybe_exclude! {
    dylint_linting::dylint_library!();
}

dylint_linting::__maybe_mangle! {
    #[allow(clippy::no_mangle_with_rust_abi)]
    pub fn register_lints(sess: &Session, lint_store: &mut LintStore) {
        dylint_linting::init_config(sess);
        lint_store.register_lints(&[INCONSISTENT_QUALIFICATION]);
        let macro_arguments = Arc::new(Mutex::new(HashMap::new()));
        let early_arguments = macro_arguments.clone();
        lint_store.register_pre_expansion_lint_pass(Box::new(move || {
            Box::new(MacroArguments(early_arguments.clone()))
        }));
        lint_store.register_late_lint_pass(Box::new(move |_| {
            Box::new(InconsistentQualification {
                macro_arguments: macro_arguments.clone(),
                ..InconsistentQualification::default()
            })
        }));
    }
}

dylint_linting::declare_lint! {
    /// ### What it does
    ///
    /// Checks paths where imports and qualified uses are mixed for items from the
    /// same module. Functions are called through their parent module, as in
    /// `env::var("LD_PRELOAD")` with `use std::env;`. Other items are imported
    /// by their full path and used by their short name, as in
    /// `VarError::NotPresent` with `use std::env::VarError;`.
    /// A file that follows both conventions produces no finding.
    ///
    /// ### Why is this bad?
    ///
    /// A module-qualified call shows where the function comes from. Direct imports keep
    /// type and constant names short.
    ///
    /// ### Known problems
    ///
    /// - Re-exports may not be handled correctly.
    ///
    /// ### Automatic fixes
    ///
    /// For functions, the lint replaces direct imports and bare calls with a parent
    /// module import and module-qualified calls. It reuses the module import when
    /// one is already in scope. For other items, it can use an existing name or add
    /// a rooted import alongside the existing imports and shorten the corresponding
    /// paths. Findings that share an import carry the same complete edit.
    ///
    /// Use `cargo dylint --fix --lib inconsistent_qualification` to apply
    /// machine-applicable suggestions.
    ///
    /// The lint skips paths that require qualification to preserve name resolution or
    /// an existing import's lint expectations. It also skips paths that rely on a
    /// conditional import outside their own configuration. It adds imports for
    /// structs, enums, unions, type aliases, constants, statics and modules
    /// with a single namespace binding.
    ///
    /// Suggestions inside macro arguments are machine-applicable when the lint
    /// identifies the macro as coming from `core`, `std` or `alloc`. Other macro
    /// arguments get suggestions marked `MaybeIncorrect` for manual review.
    ///
    /// ### Example
    ///
    /// ```rust
    /// use std::env::var;
    /// fn main() {
    ///     assert_eq!(var("LD_PRELOAD"), Err(std::env::VarError::NotPresent));
    /// }
    /// ```
    ///
    /// The lint leaves this file alone because it follows both conventions.
    ///
    /// ```rust
    /// use std::env::{self, VarError};
    ///
    /// fn main() {
    ///     assert_eq!(env::var("LD_PRELOAD"), Err(VarError::NotPresent));
    /// }
    /// ```
    ///
    /// Separate imports have the same result.
    ///
    /// ```rust
    /// use std::env;
    /// use std::env::VarError;
    ///
    /// fn main() {
    ///     assert_eq!(env::var("LD_PRELOAD"), Err(VarError::NotPresent));
    /// }
    /// ```
    pub INCONSISTENT_QUALIFICATION,
    Warn,
    "inconsistent qualification of module items",
}

dylint_linting::impl_lint_pass!(MacroArguments => []);
dylint_linting::impl_lint_pass!(InconsistentQualification => [INCONSISTENT_QUALIFICATION]);

// A forwarding macro can leave no expansion marks on its argument or its HIR parents.
struct MacroArguments(Arc<Mutex<HashMap<BytePos, Vec<Span>>>>);

impl EarlyLintPass for MacroArguments {
    fn check_item(&mut self, cx: &EarlyContext<'_>, item: &rustc_ast::Item) {
        self.0
            .lock()
            .unwrap()
            .entry(source_start(cx.sess(), item.span))
            .or_default();
    }

    fn check_mac(&mut self, cx: &EarlyContext<'_>, mac: &MacCall) {
        let span = mac.args.dspan.entire();
        let mut arguments = vec![span];
        record_nested_macro_arguments(&mac.args.tokens, &mut arguments);
        self.0
            .lock()
            .unwrap()
            .entry(source_start(cx.sess(), span))
            .or_default()
            .extend(arguments);
    }
}

fn record_nested_macro_arguments(tokens: &TokenStream, arguments: &mut Vec<Span>) {
    let mut previous = None;
    let mut macro_bang = false;
    for tree in tokens.iter() {
        match tree {
            TokenTree::Token(token, _) => {
                macro_bang = matches!(token.kind, TokenKind::Bang)
                    && previous.is_some_and(|kind| matches!(kind, TokenKind::Ident(..)));
                previous = Some(token.kind);
            }
            TokenTree::Delimited(span, _, _, inner) => {
                if macro_bang {
                    arguments.push(span.entire());
                }
                record_nested_macro_arguments(inner, arguments);
                macro_bang = false;
                previous = None;
            }
        }
    }
}

fn macro_applicability(
    tcx: TyCtxt<'_>,
    hir_id: HirId,
    path_span: Span,
    arguments: Option<&[Span]>,
) -> Applicability {
    // Files parsed by an expansion such as `include!` may never reach the early pass.
    let Some(arguments) = arguments else {
        return Applicability::MaybeIncorrect;
    };
    let mut containing_arguments = arguments
        .iter()
        .filter(|span| span.contains(path_span))
        .peekable();
    if containing_arguments.peek().is_none() {
        return Applicability::MachineApplicable;
    }
    let mut trusted_calls = Vec::new();
    for expansion in tcx
        .hir_parent_iter(hir_id)
        .flat_map(|(parent, _)| tcx.hir_span(parent).macro_backtrace())
        .filter(|expansion| {
            matches!(expansion.kind, ExpnKind::Macro(..)) && expansion.call_site.contains(path_span)
        })
    {
        if !expansion.macro_def_id.is_some_and(|id| {
            !id.is_local() && matches!(tcx.crate_name(id.krate).as_str(), "core" | "std" | "alloc")
        }) {
            return Applicability::MaybeIncorrect;
        }
        trusted_calls.push(expansion.call_site);
    }
    if containing_arguments.all(|args| {
        trusted_calls
            .iter()
            .any(|call| call.hi() == args.hi() && call.contains(*args))
    }) {
        Applicability::MachineApplicable
    } else {
        Applicability::MaybeIncorrect
    }
}

#[derive(Default)]
struct InconsistentQualification {
    // An empty import replacement means the existing use tree can be extended.
    pending: Vec<(HirId, [Span; 4], String, Ident, String, bool)>,
    macro_arguments: Arc<Mutex<HashMap<BytePos, Vec<Span>>>>,
    used_names: HashSet<(LocalModId, Symbol)>,
    qualifier_uses: HashMap<(LocalModId, Symbol, DefId), HashSet<Span>>,
    edited_qualifiers: HashMap<Span, (LocalModId, Symbol, DefId)>,
    globbed_modules: HashSet<DefId>,
    prelude_names: HashSet<Symbol>,
    qualified_functions: HashSet<(DefId, Symbol, DefId)>,
    bare_functions: HashMap<(LocalModId, DefId), Vec<(HirId, Ident, Applicability)>>,
    mixed_modules: HashMap<(LocalModId, DefId), (Span, Vec<(HirId, Span, Ident, Applicability)>)>,
    uses: ScopedUses,
}

impl<'tcx> LateLintPass<'tcx> for InconsistentQualification {
    fn check_crate(&mut self, cx: &LateContext<'tcx>) {
        self.uses = ScopedUses::collect(cx.tcx);
    }

    fn check_path(&mut self, cx: &LateContext<'tcx>, path: &Path<'tcx>, hir_id: HirId) {
        if let Some(first) = path.segments.first() {
            let module = cx.tcx.parent_module(hir_id);
            self.used_names.insert((module, first.ident.name));
            if let Some(key) = private_qualifier(cx.tcx, hir_id, first) {
                self.qualifier_uses
                    .entry(key)
                    .or_default()
                    .insert(first.ident.span);
            }
        }
        // smoelius: On the Dylint source code itself, simply checking
        // `path.span.in_derive_expansion()` isn't sufficient to prevent false positives.
        // A derive can give a path it writes the span of the attribute that asked for it
        // (`thiserror`'s `#[from]`), so the span is no expansion; the impl it writes is marked.
        let node = cx.tcx.hir_node(hir_id);
        let is_import = matches!(
            node,
            Node::Item(Item {
                kind: ItemKind::Use(..),
                ..
            }) | Node::NestedUseTree(_)
        );
        let is_source = !is_import
            && !path.span.from_expansion()
            && !in_automatically_derived(cx.tcx, hir_id)
            && !cx
                .tcx
                .hir_parent_iter(hir_id)
                .any(|(hir_id, _)| cx.tcx.hir_span(hir_id).in_derive_expansion());
        let module = cx.tcx.parent_module(hir_id);
        let applicability = || {
            macro_applicability(
                cx.tcx,
                hir_id,
                path.span,
                self.macro_arguments
                    .lock()
                    .unwrap()
                    .get(&source_start(cx.sess(), path.span))
                    .map(Vec::as_slice),
            )
        };
        let function = matches!(path.res, Res::Def(DefKind::Fn, _));
        if !is_import
            && let ([segment], Res::Def(DefKind::Fn, function)) = (path.segments, path.res)
        {
            self.bare_functions
                .entry((module, function))
                .or_default()
                .push((
                    hir_id,
                    segment.ident,
                    if is_source {
                        applicability()
                    } else {
                        Applicability::Unspecified
                    },
                ));
        }
        if let ([.., qualifier, last], Res::Def(DefKind::Fn, function)) = (path.segments, path.res)
            && let Some(module) = qualifier.res.mod_def_id()
            && module.is_local()
        {
            self.qualified_functions
                .insert((module, last.ident.name, function));
        }
        if is_source
            && let Some((span, note_span, note, source_module, import_span)) =
                find_qualification(cx, &self.uses, path, hir_id)
        {
            let applicability = applicability();
            let (_, qualified_functions) = self
                .mixed_modules
                .entry((module, source_module))
                .or_insert((note_span, Vec::new()));
            if function {
                if let [first, .., qualifier, _] = path.segments
                    && qualifier.res.mod_def_id() == Some(source_module)
                    && first.ident.name != kw::Super
                    && private_qualifier(cx.tcx, hir_id, first).is_none()
                {
                    qualified_functions.push((
                        hir_id,
                        first.ident.span.with_hi(qualifier.ident.span.hi()),
                        qualifier.ident,
                        applicability,
                    ));
                }
                return;
            }
            let shortening = shorten_path(cx, &self.uses, path, hir_id, span);
            let import = if shortening.is_none() {
                additional_import(
                    cx,
                    &self.uses,
                    path,
                    hir_id,
                    span,
                    source_module,
                    import_span,
                )
            } else {
                None
            };
            if let Some((destination, edit, name, statement)) = import {
                if let Some(first) = path.segments.first()
                    && let Some(key) = private_qualifier(cx.tcx, hir_id, first)
                {
                    self.edited_qualifiers.insert(edit, key);
                }
                self.pending.push((
                    hir_id,
                    [span, note_span, destination, edit],
                    note,
                    name,
                    statement,
                    applicability == Applicability::MachineApplicable,
                ));
                return;
            }
            let Some((edit_span, name)) = shortening else {
                return;
            };
            let expected = cx
                .tcx
                .lint_level_spec_at_node(INCONSISTENT_QUALIFICATION, cx.last_node_with_lint_attrs)
                .is_expect();
            span_lint_and_then(
                cx,
                INCONSISTENT_QUALIFICATION,
                span,
                "inconsistent qualification",
                |diag| {
                    diag.span_note(note_span, note);
                    if !expected {
                        diag.span_suggestion(
                            edit_span,
                            "use the name in scope",
                            name.to_string(),
                            applicability,
                        );
                    }
                },
            );
        }
    }

    fn check_pat(&mut self, cx: &LateContext<'tcx>, pat: &'tcx Pat<'tcx>) {
        if let PatKind::Binding(_, _, ident, _) = pat.kind {
            self.used_names
                .insert((cx.tcx.parent_module(pat.hir_id), ident.name));
        }
    }

    fn check_item(&mut self, cx: &LateContext<'tcx>, item: &'tcx Item<'tcx>) {
        if let ItemKind::Use(tree) = &item.kind {
            let module = cx.tcx.parent_module(item.hir_id());
            if matches!(
                item.span.ctxt().outer_expn_data().kind,
                ExpnKind::AstPass(AstPass::StdImports)
            ) {
                // The resolver uses this glob as a prelude without resolving its HIR path.
                let path: Vec<_> = tree
                    .prefix
                    .segments
                    .iter()
                    .map(|segment| segment.ident.name)
                    .filter(|&name| name != kw::PathRoot)
                    .collect();
                self.prelude_names.extend(
                    lookup_path(cx.tcx, PathNS::Type, &path)
                        .into_iter()
                        .flat_map(|id| cx.tcx.module_children(id))
                        .filter(|child| child.vis.is_public())
                        .map(|child| child.ident.name),
                );
            }
            collect_function_import_references(
                cx.tcx,
                module.to_def_id(),
                None,
                tree,
                &mut self.qualified_functions,
            );
            collect_use_names(
                tree,
                module,
                &mut self.used_names,
                &mut self.globbed_modules,
            );
        }
    }

    fn check_crate_post(&mut self, cx: &LateContext<'tcx>) {
        let mut mixed: Vec<_> = self.mixed_modules.iter().collect();
        mixed.sort_by_key(|(_, (note, _))| note.lo());
        for (&(module, source), (note, qualified)) in mixed {
            self.report_function_edits(cx, module, source, *note, qualified);
        }
        if self.pending.is_empty() {
            return;
        }
        let changed_uses: HashSet<_> = self
            .edited_qualifiers
            .keys()
            .map(|span| (span.lo(), span.ctxt()))
            .collect();
        let mut destinations = HashMap::new();
        let mut ambiguous = HashSet::new();
        for (hir_id, [_, _, import_span, _], _, name, statement, _) in &self.pending {
            let key = (cx.tcx.parent_module(*hir_id), name.name);
            if destinations
                .insert(key, (import_span, statement))
                .is_some_and(|previous| previous != (import_span, statement))
            {
                ambiguous.insert(key);
            }
        }

        // All findings for a use tree share the complete suggestion. Applying any one
        // of them imports each name once and uses every name it introduces.
        self.pending
            .sort_by_key(|(_, [_, _, destination, _], _, _, _, machine_applicable)| {
                (destination.lo(), destination.hi(), *machine_applicable)
            });
        for group in self
            .pending
            .chunk_by(|left, right| left.1[2] == right.1[2] && left.5 == right.5)
        {
            let has_edit = |finding: &(HirId, [Span; 4], String, Ident, String, bool)| {
                let (hir_id, [_, _, destination, edit], _, name, ref statement, _) = *finding;
                let key = (cx.tcx.parent_module(hir_id), name.name);
                !ambiguous.contains(&key)
                    && self.edited_qualifiers.get(&edit).is_none_or(|qualifier| {
                        self.qualifier_uses
                            .get(qualifier)
                            .into_iter()
                            .flatten()
                            .any(|span| !changed_uses.contains(&(span.lo(), span.ctxt())))
                    })
                    && (!statement.is_empty() && !destination.is_empty()
                        || !self.used_names.contains(&key)
                            && !self.globbed_modules.contains(&key.0.to_def_id())
                            && !self.prelude_names.contains(&name.name))
                    && (!statement.is_empty()
                        || destination.is_empty()
                        || cx.sess().source_map().span_to_snippet(destination).is_ok())
            };
            let show_edit = |hir_id| {
                let level = cx
                    .tcx
                    .lint_level_spec_at_node(INCONSISTENT_QUALIFICATION, hir_id);
                !level.is_allow() && !level.is_expect()
            };
            let edits = import_edits(
                cx,
                group[0].1[2],
                group
                    .iter()
                    .filter(|finding| has_edit(finding) && show_edit(finding.0))
                    .map(|(_, [_, _, _, edit], _, name, statement, _)| {
                        (*edit, *name, statement.as_str())
                    })
                    .collect(),
            );
            for finding in group {
                let (hir_id, [span, note_span, ..], note, _, _, machine_applicable) = finding;
                if !has_edit(finding) {
                    continue;
                }
                let suggestion = edits.as_ref().filter(|_| show_edit(*hir_id));
                span_lint_hir_and_then(
                    cx,
                    INCONSISTENT_QUALIFICATION,
                    *hir_id,
                    *span,
                    "inconsistent qualification",
                    |diag| {
                        diag.span_note(*note_span, note.clone());
                        if let Some(edits) = suggestion {
                            diag.multipart_suggestion(
                                "import the name and shorten the qualified path",
                                edits.clone(),
                                if *machine_applicable {
                                    Applicability::MachineApplicable
                                } else {
                                    Applicability::MaybeIncorrect
                                },
                            );
                        }
                    },
                );
            }
        }
    }
}

impl InconsistentQualification {
    fn report_function_edits(
        &self,
        cx: &LateContext<'_>,
        module: LocalModId,
        source: DefId,
        note: Span,
        qualified: &[(HirId, Span, Ident, Applicability)],
    ) {
        let tcx = cx.tcx;
        if self.globbed_modules.contains(&module.to_def_id()) {
            return;
        }
        let Some(name) = tcx.opt_item_name(source) else {
            return;
        };
        let res = Res::Def(DefKind::Mod, source);
        let mut names = tcx
            .module_children_local(module.to_local_def_id())
            .iter()
            .filter(|child| child.ident.name == name);
        let imported = match names.next() {
            Some(child) if child.res.mod_def_id() == Some(source) && names.next().is_none() => true,
            Some(_) => return,
            None if self.used_names.contains(&(module, name))
                || self.prelude_names.contains(&name)
                || tcx
                    .resolutions(())
                    .ambig_module_children
                    .get(&module.to_local_def_id())
                    .is_some_and(|children| {
                        children.iter().any(|child| {
                            child.main.ident.name == name || child.second.ident.name == name
                        })
                    })
                || tcx.resolutions(()).stripped_cfg_items.iter().any(|item| {
                    item.parent_scope == module.to_def_id() && item.ident.name == name
                }) =>
            {
                return;
            }
            None => false,
        };
        let Some((mut edits, bindings)) = function_import_edits(cx, module, source, imported)
        else {
            return;
        };

        if edits.is_empty() {
            let Some(&(_, span, _, _)) = qualified.first() else {
                return;
            };
            if !imported {
                let Some(path) = rooted_module_path(cx, source) else {
                    return;
                };
                let Some(edit) = import_destination(cx, module, span, &format!("use {path};"))
                else {
                    return;
                };
                edits.push(edit);
            }
        }

        let mut findings = Vec::new();
        let mut machine_applicable = true;
        for (imported_name, original, id) in bindings {
            if self
                .qualified_functions
                .contains(&(module.to_def_id(), imported_name, id))
            {
                return;
            }
            let Some(paths) = self.bare_functions.get(&(module, id)) else {
                return;
            };
            let mut found = false;
            for &(hir_id, ident, applicability) in paths {
                if ident.name != imported_name {
                    continue;
                }
                if applicability == Applicability::Unspecified
                    || !matching_source(cx, note, ident.span)
                    || !module_name_available(tcx, module, res, name, hir_id, ident.span, imported)
                    || path_scopes(tcx, hir_id).iter().any(|node| {
                        matches!(node, Node::Block(block) if block_bindings(tcx, block, module.to_def_id())
                            .iter().any(|(binding, ..)| binding.name == imported_name))
                    })
                {
                    return;
                }
                found = true;
                machine_applicable &= applicability == Applicability::MachineApplicable;
                edits.push((ident.span, format!("{name}::{original}")));
                findings.push((hir_id, ident.span));
            }
            if !found {
                return;
            }
        }
        for &(hir_id, span, qualifier, applicability) in qualified {
            if span.lo() == qualifier.span.lo() {
                continue;
            }
            if !matching_source(cx, note, span)
                || !module_name_available(tcx, module, res, name, hir_id, span, imported)
            {
                return;
            }
            machine_applicable &= applicability == Applicability::MachineApplicable;
            edits.push((span, name.to_string()));
            findings.push((hir_id, span));
        }
        edits.sort_by_key(|(span, _)| (span.lo(), span.hi()));
        edits.dedup();
        findings.sort_by_key(|(_, span)| (span.lo(), span.hi()));
        findings.dedup_by_key(|(_, span)| *span);
        let applicability = if machine_applicable {
            Applicability::MachineApplicable
        } else {
            Applicability::MaybeIncorrect
        };
        let note_message = format!(
            "items from `{}` were imported here",
            path_to_string(&cx.get_def_path(source))
        );
        for (hir_id, span) in findings {
            let level = tcx.lint_level_spec_at_node(INCONSISTENT_QUALIFICATION, hir_id);
            span_lint_hir_and_then(
                cx,
                INCONSISTENT_QUALIFICATION,
                hir_id,
                span,
                "inconsistent qualification",
                |diag| {
                    diag.span_note(note, note_message.clone());
                    if !level.is_expect() {
                        diag.multipart_suggestion(
                            "call the functions through their module",
                            edits.clone(),
                            applicability,
                        );
                    }
                },
            );
        }
    }
}

fn module_name_available(
    tcx: TyCtxt<'_>,
    module: LocalModId,
    res: Res,
    name: Symbol,
    hir_id: HirId,
    span: Span,
    imported: bool,
) -> bool {
    let ident = Ident::new(name, span);
    let scopes = path_scopes(tcx, hir_id);
    if imported {
        binding_is_visible(tcx, &scopes, module.to_def_id(), ident, res, hir_id)
    } else {
        !scopes
            .iter()
            .any(|&node| scope_has_name(tcx, node, module.to_def_id(), ident))
    }
}

fn function_import_edits(
    cx: &LateContext<'_>,
    module: LocalModId,
    source: DefId,
    mut imported: bool,
) -> Option<(Vec<(Span, String)>, Vec<(Symbol, Ident, DefId)>)> {
    let tcx = cx.tcx;
    let map = cx.sess().source_map();
    let mut edits = Vec::new();
    let mut bindings = Vec::new();
    for &id in tcx.hir_get_module(module).0.item_ids {
        let item = tcx.hir_item(id);
        let ItemKind::Use(tree) = &item.kind else {
            continue;
        };
        if item.span.from_expansion()
            || !item.vis_span.is_empty()
            || !tcx.hir_attrs(item.hir_id()).is_empty()
        {
            continue;
        }
        let mut remaining = Vec::new();
        let prefix = match tree.kind {
            UseKind::Single(_) => {
                let [.., parent, _] = tree.prefix.segments else {
                    continue;
                };
                if parent.res.mod_def_id() != Some(source) {
                    continue;
                }
                parent.ident.span
            }
            UseKind::Nested { .. } => {
                if tree
                    .prefix
                    .segments
                    .last()
                    .and_then(|segment| segment.res.mod_def_id())
                    != Some(source)
                {
                    continue;
                }
                tree.prefix.span
            }
            UseKind::Glob => continue,
        };
        let leaves = match tree.kind {
            UseKind::Nested { items } => items.iter().map(|(leaf, ..)| leaf).collect(),
            _ => vec![tree],
        };
        let previous = bindings.len();
        for leaf in leaves {
            let UseKind::Single(binding) = leaf.kind else {
                return None;
            };
            let original = leaf.prefix.segments.last()?.ident;
            if let Some(id) = leaf.prefix.res.iter().flatten().find_map(|res| match res {
                Res::Def(DefKind::Fn, id) => Some(*id),
                _ => None,
            }) {
                if binding.name.as_str() == "_" {
                    return None;
                }
                bindings.push((binding.name, original, id));
            } else {
                let leaf_span = leaf
                    .prefix
                    .span
                    .with_hi(binding.span.hi().max(leaf.prefix.span.hi()));
                remaining.push(normalize_use_leaf(&map.span_to_snippet(leaf_span).ok()?));
            }
        }
        if bindings.len() == previous {
            continue;
        }
        let original = map.span_to_snippet(item.span).ok()?;
        if original.contains("//") || original.contains("/*") {
            return None;
        }
        if !imported {
            remaining.push("self".to_owned());
            imported = true;
        }
        remaining.sort_by(|left, right| compare_use_paths(left, right));
        let replacement = match remaining.as_slice() {
            [] => {
                let next = map.next_point(item.span);
                let indent = map.indentation_before(item.span)?;
                let before = map.span_to_prev_source(item.span).ok()?;
                if map.span_to_snippet(next).ok()? != "\n"
                    || !before.ends_with(&format!("\n{indent}"))
                {
                    return None;
                }
                // Consume the newline before the import, leaving its trailing spacing intact.
                let lo = item.span.lo() - BytePos(u32::try_from(indent.len() + 1).ok()?);
                edits.push((item.span.with_lo(lo), String::new()));
                continue;
            }
            [only] if only == "self" => format!("use {};", rooted_module_path(cx, source)?),
            [only] if only.starts_with("self as ") => {
                format!(
                    "use {}{};",
                    rooted_module_path(cx, source)?,
                    &only["self".len()..]
                )
            }
            [only] => format!("use {}::{only};", rooted_module_path(cx, source)?),
            _ => format!(
                "use {}::{{{}}};",
                rooted_module_path(cx, source)?,
                remaining.join(", ")
            ),
        };
        if !matching_source(cx, prefix, item.span) {
            return None;
        }
        edits.push((item.span, replacement));
    }
    Some((edits, bindings))
}

fn collect_function_import_references(
    tcx: TyCtxt<'_>,
    module: DefId,
    parent: Option<DefId>,
    tree: &UseTree<'_>,
    references: &mut HashSet<(DefId, Symbol, DefId)>,
) {
    let resolve = |segments: &[PathSegment<'_>]| {
        segments.iter().fold(parent, |base, segment| {
            segment
                .res
                .mod_def_id()
                .or_else(|| match segment.ident.name {
                    kw::Crate => Some(CRATE_DEF_ID.to_def_id()),
                    kw::SelfLower => Some(base.unwrap_or(module)),
                    kw::Super => tcx.opt_parent(base.unwrap_or(module)),
                    _ => None,
                })
        })
    };
    match tree.kind {
        UseKind::Nested { items } => {
            let prefix = resolve(tree.prefix.segments);
            for (child, ..) in items {
                collect_function_import_references(tcx, module, prefix, child, references);
            }
        }
        UseKind::Single(_) => {
            if let [prefix @ .., last] = tree.prefix.segments
                && let Some(parent) = resolve(prefix)
                && parent.is_local()
                && let Some(Res::Def(DefKind::Fn, function)) = tree.prefix.res.value_ns
            {
                references.insert((parent, last.ident.name, function));
            }
        }
        UseKind::Glob => {}
    }
}

fn collect_use_names(
    tree: &UseTree<'_>,
    module: LocalModId,
    names: &mut HashSet<(LocalModId, Symbol)>,
    globs: &mut HashSet<DefId>,
) {
    if matches!(tree.kind, UseKind::Glob) {
        globs.extend(tree.prefix.res.iter().flatten().filter_map(Res::opt_def_id));
    }
    if let Some(first) = tree.prefix.segments.first() {
        names.insert((module, first.ident.name));
    }
    if let UseKind::Nested { items } = tree.kind {
        for (child, ..) in items {
            collect_use_names(child, module, names, globs);
        }
    }
}

/// The crate's source `use` items, grouped by enclosing scope (`None` for the crate root), each
/// group in source order. Built once per crate, so a path checks only the imports of its own
/// scopes instead of walking each scope's subtree.
#[derive(Default)]
struct ScopedUses(HashMap<Option<HirId>, Vec<ItemId>>);

impl ScopedUses {
    fn collect(tcx: TyCtxt<'_>) -> Self {
        let mut uses: HashMap<_, Vec<_>> = HashMap::new();
        for item_id in tcx.hir_free_items() {
            let item = tcx.hir_item(item_id);
            if matches!(item.kind, ItemKind::Use(..)) && !item.span.from_expansion() {
                uses.entry(tcx.hir_get_enclosing_scope(item.hir_id()))
                    .or_default()
                    .push(item_id);
            }
        }
        for group in uses.values_mut() {
            group.sort_by_key(|&item_id| tcx.hir_item(item_id).span.lo());
        }
        Self(uses)
    }

    fn in_scope<'tcx>(
        &self,
        tcx: TyCtxt<'tcx>,
        scope: Option<HirId>,
    ) -> impl Iterator<Item = &'tcx Item<'tcx>> {
        self.0
            .get(&scope)
            .into_iter()
            .flatten()
            .map(move |&item_id| tcx.hir_item(item_id))
    }
}

fn find_qualification(
    cx: &LateContext<'_>,
    uses: &ScopedUses,
    path: &Path<'_>,
    hir_id: HirId,
) -> Option<(Span, Span, String, DefId, Option<Span>)> {
    let tcx = cx.tcx;
    let in_crate_root = tcx.parent_module(hir_id).is_top_level_module();
    // Enclosing scopes from innermost outward. Crate-root imports (scope `None`) are in scope
    // only for paths in the crate-root module.
    let scopes: Vec<_> = successors(Some(tcx.hir_get_enclosing_scope(hir_id)), |scope| {
        scope.map(|scope| tcx.hir_get_enclosing_scope(scope))
    })
    .filter(|scope| scope.is_some() || in_crate_root)
    .collect();
    // Check only modules present in the path, not all ancestors of the resolved item.
    path.segments
        .iter()
        .rev()
        .filter_map(|segment| segment.res.mod_def_id())
        .find_map(|source_module| {
            let syms_mod = cx.get_def_path(source_module);
            scopes.iter().find_map(|&enclosing_scope_hir_id| {
                let matcher = UseMatcher {
                    cx,
                    enclosing_scope_hir_id,
                    path,
                    syms_mod: &syms_mod,
                    source_module,
                    path_hir_id: hir_id,
                };
                uses.in_scope(tcx, enclosing_scope_hir_id)
                    .find_map(|item| matcher.match_item(item))
            })
        })
}

fn shorten_path(
    cx: &LateContext<'_>,
    uses: &ScopedUses,
    path: &Path<'_>,
    hir_id: HirId,
    report_span: Span,
) -> Option<(Span, Ident)> {
    let tcx = cx.tcx;
    let module = tcx.parent_module(hir_id);
    let scopes = path_scopes(tcx, hir_id);
    let first = path.segments.first()?;
    let module_children = tcx.module_children_local(module.to_local_def_id());
    let imported_qualifier = qualifier_is_imported(tcx, module, &scopes, first.ident.name);
    let end = path
        .segments
        .iter()
        .position(|segment| segment.args.is_some())
        .map_or(path.segments.len(), |i| i + 1);
    for (i, segment) in path.segments[..end].iter().enumerate().skip(1).rev() {
        let edit_span = first.ident.span.with_hi(segment.ident.span.hi());
        if !report_span.contains(edit_span)
            || first.ident.span.ctxt() != segment.ident.span.ctxt()
            || cx.sess().source_map().span_to_snippet(edit_span).is_err()
        {
            continue;
        }
        let block_names = scopes
            .iter()
            .filter_map(|node| match node {
                Node::Block(block) => Some(*block),
                _ => None,
            })
            .flat_map(|block| block_bindings(tcx, block, module.to_def_id()));
        let module_names = module_children
            .iter()
            .map(|child| (child.ident, child.res.map_id(|never| match never {}), false));
        for (name, res, _) in block_names
            .chain(module_names)
            .filter(|(_, res, _)| *res == segment.res)
        {
            let ident = Ident::new(name.name, segment.ident.span);
            if name.normalize_to_macros_2_0() != ident.normalize_to_macros_2_0()
                || !binding_is_visible(tcx, &scopes, module.to_def_id(), ident, res, hir_id)
            {
                continue;
            }
            let mut segments = path.segments[i..].to_vec();
            segments[0].ident = ident;
            let shortened = Path {
                segments: &segments,
                ..*path
            };
            if find_qualification(cx, uses, &shortened, hir_id).is_some() {
                continue;
            }
            if !imported_qualifier {
                return Some((edit_span, ident));
            }
        }
    }
    None
}

fn path_scopes(tcx: TyCtxt<'_>, hir_id: HirId) -> Vec<Node<'_>> {
    tcx.hir_parent_iter(hir_id)
        .map(|(_, node)| node)
        .take_while(|node| {
            !matches!(
                node,
                Node::Item(Item {
                    kind: ItemKind::Mod(..),
                    ..
                })
            )
        })
        .collect()
}

fn qualifier_is_imported(
    tcx: TyCtxt<'_>,
    module: LocalModId,
    scopes: &[Node<'_>],
    first: Symbol,
) -> bool {
    // Removing a qualifier can remove the last use of its import, causing a
    // compilation error when unused imports are denied.
    tcx.module_children_local(module.to_local_def_id())
        .iter()
        .any(|child| {
            child.ident.name == first
                && child.reexport_chain.iter().any(|reexport| {
                    reexport.id().is_some_and(|id| {
                        let span = tcx.def_span(id);
                        !span.is_dummy() && !span.from_expansion()
                    })
                })
        })
        || scopes.iter().any(|node| {
            let Node::Block(block) = node else {
                return false;
            };
            block.stmts.iter().any(|stmt| {
                let StmtKind::Item(id) = stmt.kind else {
                    return false;
                };
                match &tcx.hir_item(id).kind {
                    ItemKind::Use(tree) => use_bindings(tcx, tree, module.to_def_id())
                        .iter()
                        .any(|(name, ..)| name.name == first),
                    ItemKind::ExternCrate(_, name) => name.name == first,
                    _ => false,
                }
            })
        })
}

fn additional_import(
    cx: &LateContext<'_>,
    uses: &ScopedUses,
    path: &Path<'_>,
    hir_id: HirId,
    report_span: Span,
    source_module: DefId,
    import_span: Option<Span>,
) -> Option<(Span, Span, Ident, String)> {
    let tcx = cx.tcx;
    let module = tcx.parent_module(hir_id);
    let first = path.segments.first()?;
    let index = path
        .segments
        .iter()
        .position(|segment| segment.res.mod_def_id() == Some(source_module))?
        + 1;
    let segment = path.segments.get(index)?;
    let ident = segment.ident;
    let edit_span = first.ident.span.with_hi(ident.span.hi());
    let scopes = path_scopes(tcx, hir_id);
    if (first.ident.name == kw::Super && report_span.hi() < edit_span.hi())
        || !(report_span.contains(edit_span) || edit_span.contains(report_span))
        || path.segments[..index]
            .iter()
            .any(|segment| segment.args.is_some() || segment.ident.span.ctxt() != ident.span.ctxt())
        || !importable_name(tcx, module, source_module, segment)
        || scopes
            .iter()
            .any(|&node| scope_has_name(tcx, node, module.to_def_id(), ident))
    {
        return None;
    }
    let shortened = Path {
        segments: &path.segments[index..],
        ..*path
    };
    if find_qualification(cx, uses, &shortened, hir_id).is_some() {
        return None;
    }

    let source_map = cx.sess().source_map();
    source_map.span_to_snippet(edit_span).ok()?;
    if !path.span.at_least_rust_2018() {
        return None;
    }

    if qualifier_is_imported(tcx, module, &scopes, first.ident.name)
        && root_qualifier(tcx, hir_id, first).is_none()
    {
        return None;
    }

    let prefix = rooted_module_path(cx, source_module)?;
    if let Some(destination) = import_span
        && let Ok(original) = source_map.span_to_snippet(destination)
        && !original.contains("//")
        && !original.contains("/*")
        && (original.starts_with('{')
            || !qualifier_is_imported(tcx, module, &scopes, first.ident.name))
        && matching_source(cx, destination, edit_span)
    {
        return Some((destination, edit_span, ident, String::new()));
    }

    let statement = format!("use {prefix}::{ident};");
    let (destination, replacement) = import_destination(cx, module, edit_span, &statement)?;
    Some((destination, edit_span, ident, replacement))
}

fn private_qualifier(
    tcx: TyCtxt<'_>,
    hir_id: HirId,
    first: &PathSegment<'_>,
) -> Option<(LocalModId, Symbol, DefId)> {
    let module = tcx.parent_module(hir_id);
    let (id, public) = root_qualifier(tcx, hir_id, first)?;
    (!public).then_some((module, first.ident.name, id))
}

fn root_qualifier(
    tcx: TyCtxt<'_>,
    hir_id: HirId,
    first: &PathSegment<'_>,
) -> Option<(DefId, bool)> {
    let id = first.res.mod_def_id()?;
    let module = tcx.parent_module(hir_id);
    if path_scopes(tcx, hir_id)
        .iter()
        .any(|&node| scope_has_name(tcx, node, module.to_def_id(), first.ident))
    {
        return None;
    }
    tcx.module_children_local(module.to_local_def_id())
        .iter()
        .find(|child| {
            child.ident.name == first.ident.name
                && child.res.mod_def_id() == Some(id)
                && child.reexport_chain.iter().any(|reexport| {
                    reexport.id().is_some_and(|id| {
                        let span = tcx.def_span(id);
                        !span.is_dummy() && !span.from_expansion()
                    })
                })
        })
        .map(|child| (id, child.vis.is_public()))
}

fn rooted_module_path(cx: &LateContext<'_>, module: DefId) -> Option<String> {
    let mut path = cx.get_def_path(module);
    if module.is_local() {
        *path.first_mut()? = kw::Crate;
    }
    Some(path_to_string(&path))
}

fn import_destination(
    cx: &LateContext<'_>,
    module: LocalModId,
    edit_span: Span,
    statement: &str,
) -> Option<(Span, String)> {
    let tcx = cx.tcx;
    let source_map = cx.sess().source_map();
    let module = tcx.hir_get_module(module).0;
    let mut imports = module
        .item_ids
        .iter()
        .map(|&id| tcx.hir_item(id))
        .filter(|item| {
            matches!(item.kind, ItemKind::Use(..))
                && !item.span.from_expansion()
                && matching_source(cx, item.span, edit_span)
        });
    let destination = if let Some(first) = imports.next() {
        let mut last = first.span;
        let mut before = None;
        for item in std::iter::once(first).chain(imports) {
            let existing = source_map.span_to_snippet(item.span).ok()?;
            if compare_use_statements(&existing, statement).is_gt() {
                before = Some(item.span.shrink_to_lo());
                break;
            }
            last = item.span;
        }
        if let Some(before) = before {
            let padding = source_map.indentation_before(before)?;
            (before, format!("{statement}\n{padding}"))
        } else {
            if source_map
                .span_to_snippet(source_map.next_point(last))
                .ok()?
                != "\n"
            {
                return None;
            }
            let padding = source_map.indentation_before(last)?;
            let point = source_map.next_point(last).shrink_to_hi();
            (point, format!("{padding}{statement}\n"))
        }
    } else {
        let point = module.spans.inject_use_span;
        let padding = source_map.indentation_before(point)?;
        (point, format!("{statement}\n\n{padding}"))
    };
    matching_source(cx, destination.0, edit_span).then_some(destination)
}

fn matching_source(cx: &LateContext<'_>, left: Span, right: Span) -> bool {
    left.ctxt() == right.ctxt() && source_start(cx.sess(), left) == source_start(cx.sess(), right)
}

fn source_start(sess: &Session, span: Span) -> BytePos {
    sess.source_map().lookup_source_file(span.lo()).start_pos
}

fn importable_name(
    tcx: TyCtxt<'_>,
    module: LocalModId,
    source_module: DefId,
    segment: &PathSegment<'_>,
) -> bool {
    let name = segment.ident.name;
    let children = source_module.as_local().map_or_else(
        || tcx.module_children(source_module),
        |module| tcx.module_children_local(module),
    );
    let mut matches = children.iter().filter(|child| child.ident.name == name);
    matches.next().is_some_and(|child| {
        child.res.map_id(|never| match never {}) == segment.res
            && matches!(
                child.res,
                Res::Def(
                    DefKind::Struct
                        | DefKind::Enum
                        | DefKind::TyAlias
                        | DefKind::Union
                        | DefKind::Const
                        | DefKind::Static { .. }
                        | DefKind::Mod,
                    _
                )
            )
            && child.vis.is_accessible_from(module.to_def_id(), tcx)
            && child
                .res
                .opt_def_id()
                .is_some_and(|id| tcx.lookup_deprecation(id).is_none())
    }) && matches.next().is_none()
        && !tcx
            .module_children_local(module.to_local_def_id())
            .iter()
            .any(|child| child.ident.name == name)
        && !tcx
            .resolutions(())
            .stripped_cfg_items
            .iter()
            .any(|item| item.parent_scope == module.to_def_id() && item.ident.name == name)
        && !tcx
            .resolutions(())
            .ambig_module_children
            .get(&module.to_local_def_id())
            .is_some_and(|children| {
                children
                    .iter()
                    .any(|child| child.main.ident.name == name || child.second.ident.name == name)
            })
}

fn scope_has_name(tcx: TyCtxt<'_>, node: Node<'_>, module: DefId, ident: Ident) -> bool {
    node.generics().is_some_and(|generics| {
        generics
            .params
            .iter()
            .any(|param| param.name.ident().name == ident.name)
    }) || scope_has_local(tcx, node, ident)
        || matches!(node, Node::Block(block) if block_bindings(tcx, block, module)
            .iter().any(|(name, ..)| name.name == ident.name))
}

fn single_import_span(tree: &UseTree<'_>, source_module: DefId) -> Option<Span> {
    let UseKind::Single(binding) = tree.kind else {
        return None;
    };
    let [.., qualifier, leaf] = tree.prefix.segments else {
        return None;
    };
    if qualifier.res.mod_def_id() != Some(source_module) {
        return None;
    }
    Some(
        leaf.ident
            .span
            .with_hi(binding.span.hi().max(leaf.ident.span.hi())),
    )
}

fn simple_import_group_span(
    cx: &LateContext<'_>,
    tree: &UseTree<'_>,
    items: &[(UseTree<'_>, HirId, LocalDefId)],
) -> Option<Span> {
    let map = cx.sess().source_map();
    if !items.iter().all(|(leaf, ..)| {
        matches!(leaf.kind, UseKind::Single(_)) && leaf.prefix.segments.len() == 1
    }) {
        return None;
    }
    let (last, ..) = items.last()?;
    let UseKind::Single(binding) = last.kind else {
        return None;
    };
    let prefix = map.span_followed_by(tree.prefix.span, "::")?;
    let opening = map.span_followed_by(prefix, "{")?;
    let last = last
        .prefix
        .span
        .with_hi(last.prefix.span.hi().max(binding.span.hi()));
    let last = map.span_followed_by(last, ",").unwrap_or(last);
    let closing = map.span_followed_by(last, "}")?;
    let braces = opening
        .with_lo(opening.hi() - BytePos(1))
        .with_hi(closing.hi());
    let text = map.span_to_snippet(braces).ok()?;
    (!text.contains("//") && !text.contains("/*")).then_some(braces)
}

fn compare_use_statements(left: &str, right: &str) -> Ordering {
    fn path(statement: &str) -> &str {
        statement
            .split_once("use ")
            .map_or(statement, |(_, path)| path)
            .trim()
            .trim_end_matches(';')
    }

    compare_use_paths(path(left), path(right))
}

fn compare_use_paths(left: &str, right: &str) -> Ordering {
    fn names(path: &str) -> impl Iterator<Item = &str> {
        path.trim_start_matches("::").split("::").map(|part| {
            let name = part.split_whitespace().next().unwrap_or_default();
            if name.starts_with('{') { "{" } else { name }
        })
    }

    for (left, right) in names(left).zip(names(right)) {
        let order = compare_use_names(left, right);
        if order != Ordering::Equal {
            return order;
        }
    }
    names(left).count().cmp(&names(right).count())
}

fn compare_use_names(left: &str, right: &str) -> Ordering {
    // The Rust 2024 style edition puts these segments around version-sorted identifiers.
    let rank = |name| match name {
        "self" => 0,
        "super" => 1,
        "crate" => 2,
        "*" => 4,
        "{" => 5,
        _ => 3,
    };
    rank(left).cmp(&rank(right)).then_with(|| {
        version_sort(
            left.trim_start_matches("r#"),
            right.trim_start_matches("r#"),
        )
    })
}

fn version_sort(mut left: &str, mut right: &str) -> Ordering {
    let mut leading_zero_order = Ordering::Equal;
    fn chunk(ident: &str) -> (&str, &str) {
        let end = if ident.starts_with('_') {
            1
        } else if ident.starts_with(|c: char| c.is_ascii_digit()) {
            ident.bytes().take_while(u8::is_ascii_digit).count()
        } else {
            ident
                .find(|c: char| c == '_' || c.is_ascii_digit())
                .unwrap_or(ident.len())
        };
        ident.split_at(end)
    }

    while !left.is_empty() && !right.is_empty() {
        let (a, left_rest) = chunk(left);
        let (b, right_rest) = chunk(right);
        let order = if let (Ok(a_number), Ok(b_number)) = (a.parse::<usize>(), b.parse::<usize>()) {
            leading_zero_order = leading_zero_order.then_with(|| b.len().cmp(&a.len()));
            a_number.cmp(&b_number)
        } else {
            (a != "_", a).cmp(&(b != "_", b))
        };
        if order != Ordering::Equal {
            return order;
        }
        left = left_rest;
        right = right_rest;
    }
    right
        .is_empty()
        .cmp(&left.is_empty())
        .then(leading_zero_order)
}

fn normalize_use_leaf(leaf: &str) -> String {
    let words: Vec<_> = leaf.split_whitespace().collect();
    match words.as_slice() {
        [name, "as", alias] if name == alias => (*name).to_owned(),
        _ => words.join(" "),
    }
}

fn import_edits(
    cx: &LateContext<'_>,
    import_span: Span,
    paths: Vec<(Span, Ident, &str)>,
) -> Option<Vec<(Span, String)>> {
    let mut names = BTreeSet::new();
    let mut statements = BTreeSet::new();
    let mut edits: Vec<_> = paths
        .into_iter()
        .map(|(span, name, statement)| {
            let name = name.to_string();
            if statement.is_empty() {
                names.insert(name.clone());
            } else {
                statements.insert(statement);
            }
            (span, name)
        })
        .collect();
    if edits.is_empty() {
        return None;
    }
    let import = if statements.is_empty() {
        let original = cx.sess().source_map().span_to_snippet(import_span).ok()?;
        let existing = original
            .strip_prefix('{')
            .and_then(|body| body.strip_suffix('}'))
            .unwrap_or(&original);
        let mut names: Vec<_> = names.into_iter().collect();
        names.extend(
            existing
                .split(',')
                .map(str::trim)
                .filter(|entry| !entry.is_empty())
                .map(normalize_use_leaf),
        );
        names.sort_by(|left, right| compare_use_paths(left, right));
        format!("{{{}}}", names.join(", "))
    } else {
        let mut statements: Vec<_> = statements.into_iter().collect();
        statements.sort_by(|left, right| compare_use_statements(left, right));
        statements.concat()
    };
    edits.push((import_span, import));
    edits.sort_by_key(|(span, _)| (span.lo(), span.hi()));
    edits.dedup();
    Some(edits)
}

fn block_bindings(tcx: TyCtxt<'_>, block: &Block<'_>, module: DefId) -> Vec<(Ident, Res, bool)> {
    block
        .stmts
        .iter()
        .filter_map(|stmt| match stmt.kind {
            StmtKind::Item(id) => Some(tcx.hir_item(id)),
            _ => None,
        })
        .flat_map(|item| match &item.kind {
            ItemKind::Use(tree) => use_bindings(tcx, tree, module),
            ItemKind::ForeignMod { items, .. } => items
                .iter()
                .map(|&id| {
                    let item = tcx.hir_foreign_item(id);
                    let def_id = item.owner_id.def_id.to_def_id();
                    (item.ident, Res::Def(tcx.def_kind(def_id), def_id), true)
                })
                .collect(),
            _ => item
                .kind
                .ident()
                .map(|ident| {
                    let def_id = item.owner_id.def_id.to_def_id();
                    (ident, Res::Def(tcx.def_kind(def_id), def_id), true)
                })
                .into_iter()
                .collect(),
        })
        .collect()
}

fn use_bindings(tcx: TyCtxt<'_>, tree: &UseTree<'_>, module: DefId) -> Vec<(Ident, Res, bool)> {
    match tree.kind {
        UseKind::Single(ident) => tree
            .prefix
            .res
            .iter()
            .flatten()
            .map(|&res| (ident, res, true))
            .collect(),
        UseKind::Nested { items } => items
            .iter()
            .flat_map(|(tree, ..)| use_bindings(tcx, tree, module))
            .collect(),
        UseKind::Glob => {
            let Some(def_id) = tree.prefix.res.iter().flatten().find_map(Res::opt_def_id) else {
                return Vec::new();
            };
            let mut ambiguous = None;
            let children = if let Some(local) = def_id.as_local() {
                ambiguous = tcx.resolutions(()).ambig_module_children.get(&local);
                tcx.module_children_local(local)
            } else {
                tcx.module_children(def_id)
            };
            children
                .iter()
                .chain(
                    ambiguous
                        .into_iter()
                        .flatten()
                        .flat_map(|child| [&child.main, &child.second]),
                )
                .filter(|child| child.vis.is_accessible_from(module, tcx))
                .map(|child| (child.ident, child.res.map_id(|never| match never {}), false))
                .collect()
        }
    }
}

fn binding_is_visible(
    tcx: TyCtxt<'_>,
    scopes: &[Node<'_>],
    module: DefId,
    ident: Ident,
    target: Res,
    path: HirId,
) -> bool {
    let namespace = target.ns();
    for &node in scopes {
        if node.generics().is_some_and(|generics| {
            generics.params.iter().any(|param| {
                param.name.ident().name == ident.name
                    && match param.kind {
                        rustc_hir::GenericParamKind::Type { .. } => {
                            namespace == Some(Namespace::TypeNS)
                        }
                        rustc_hir::GenericParamKind::Const { .. } => {
                            namespace == Some(Namespace::ValueNS)
                        }
                        rustc_hir::GenericParamKind::Lifetime { .. } => false,
                    }
            })
        }) {
            return false;
        }
        if namespace == Some(Namespace::ValueNS) && scope_has_local(tcx, node, ident) {
            return false;
        }
        if let Node::Block(block) = node {
            let bindings = block_bindings(tcx, block, module);
            let matches = || {
                bindings.iter().filter(|(name, res, _)| {
                    name.normalize_to_macros_2_0() == ident.normalize_to_macros_2_0()
                        && (res.ns() == namespace
                            || res.opt_def_id().is_some_and(|id| {
                                tcx.def_kind(id) == DefKind::Struct
                                    && namespace == Some(Namespace::ValueNS)
                            }))
                })
            };
            let explicit = matches().any(|(_, _, explicit)| *explicit);
            let mut resolved = matches().filter(|(_, _, named)| *named == explicit);
            if let Some((_, res, _)) = resolved.next() {
                return *res == target
                    && resolved.all(|(_, res, _)| *res == target)
                    && !block.stmts.iter().any(|stmt| {
                        let StmtKind::Item(id) = stmt.kind else {
                            return false;
                        };
                        let item = tcx.hir_item(id);
                        matches!(&item.kind, ItemKind::Use(tree)
                        if (import_is_expected_unused(tcx, item.hir_id()) || conditionally_imported(tcx, item.hir_id(), path))
                            && use_bindings(tcx, tree, module).iter().any(|(name, res, named)| {
                                name.name == ident.name && *res == target && *named == explicit
                            }))
                    });
            }
        }
    }
    module.as_local().is_some_and(|module| {
        tcx.module_children_local(module).iter().any(|child| {
            child.ident.normalize_to_macros_2_0() == ident.normalize_to_macros_2_0()
                && child.res.opt_def_id() == target.opt_def_id()
                && child.res.ns() == namespace
                && !child.reexport_chain.iter().any(|reexport| {
                    reexport.id().and_then(DefId::as_local).is_some_and(|id| {
                        let id = tcx.local_def_id_to_hir_id(id);
                        import_is_expected_unused(tcx, id) || conditionally_imported(tcx, id, path)
                    })
                })
        })
    })
}

fn conditionally_imported(tcx: TyCtxt<'_>, import: HirId, path: HirId) -> bool {
    std::iter::once(import)
        .chain(tcx.hir_parent_iter(import).map(|(id, _)| id))
        .any(|id| {
            tcx.hir_attrs(id).iter().any(|attr| {
                matches!(
                    attr,
                    Attribute::Parsed(AttributeKind::CfgTrace(_) | AttributeKind::CfgAttrTrace(_))
                )
            }) && id != path
                && !tcx.hir_parent_iter(path).any(|(parent, _)| parent == id)
        })
}

fn import_is_expected_unused(tcx: TyCtxt<'_>, hir_id: HirId) -> bool {
    // Using an import annotated with `expect(unused_imports)` can make the
    // expectation unfulfilled, which may be denied in the crate.
    tcx.lint_level_spec_at_node(UNUSED_IMPORTS, hir_id)
        .is_expect()
}

fn scope_has_local(tcx: TyCtxt<'_>, node: Node<'_>, ident: Ident) -> bool {
    let binds_name = |pat: &Pat<'_>| {
        !pat.walk_short(
            |pat| !matches!(pat.kind, PatKind::Binding(_, _, name, _) if name.name == ident.name),
        )
    };
    let condition_binds_name = |expr| {
        clippy_utils::visitors::for_each_expr_without_closures(expr, |expr| {
            if matches!(expr.kind, ExprKind::Let(local) if binds_name(local.pat)) {
                std::ops::ControlFlow::Break(())
            } else {
                std::ops::ControlFlow::Continue(())
            }
        })
        .is_some()
    };
    match node {
        Node::Block(block) => block.stmts.iter().any(|stmt| {
            matches!(stmt.kind, StmtKind::Let(local) if local.span.source_callsite().hi() < ident.span.lo() && binds_name(local.pat))
        }),
        Node::Arm(arm) => binds_name(arm.pat) || arm.guard.is_some_and(condition_binds_name),
        Node::Expr(expr) => match expr.kind {
            ExprKind::Closure(closure) => tcx.hir_body(closure.body).params.iter().any(|param| binds_name(param.pat)),
            ExprKind::If(condition, ..) => condition_binds_name(condition),
            _ => false,
        },
        _ => node.body_id().is_some_and(|body_id| tcx.hir_body(body_id).params.iter().any(|param| binds_name(param.pat))),
    }
}

struct UseMatcher<'cx, 'tcx, 'syms> {
    cx: &'cx LateContext<'tcx>,
    enclosing_scope_hir_id: Option<HirId>,
    path: &'cx Path<'cx>,
    syms_mod: &'syms [Symbol],
    source_module: DefId,
    path_hir_id: HirId,
}

enum PathMatch<'hir> {
    Prefix(&'hir [PathSegment<'hir>]),
    Mod,
}

impl<'tcx> UseMatcher<'_, 'tcx, '_> {
    /// Returns the diagnostic for `item` when it is a `use` that imports the path's
    /// `source_module` or a prefix of the path, and is not conditionally compiled away from it.
    fn match_item(
        &self,
        item: &'tcx Item<'tcx>,
    ) -> Option<(Span, Span, String, DefId, Option<Span>)> {
        if conditionally_imported(self.cx.tcx, item.hir_id(), self.path_hir_id) {
            return None;
        }
        let ItemKind::Use(use_tree) = &item.kind else {
            return None;
        };
        let (path_match, leaf_span, group_span) = self.match_use_tree(&[], use_tree)?;
        let (span, msg) = match path_match {
            PathMatch::Prefix(matched_prefix) => {
                let (first, last) = (matched_prefix.first()?, matched_prefix.last()?);
                let span = first.ident.span.with_hi(last.ident.span.hi());
                let path = path_to_string(matched_prefix.iter().map(|segment| &segment.ident.name));
                (span, format!("`{path}` was imported here"))
            }
            PathMatch::Mod => {
                let path = path_to_string(self.syms_mod);
                (
                    self.path.span,
                    format!("items from `{path}` were imported here"),
                )
            }
        };
        let note_span = if matches!(use_tree.kind, UseKind::Nested { .. }) {
            leaf_span
        } else {
            item.span
        };
        let import = if item.vis_span.is_empty()
            && self.cx.tcx.hir_attrs(item.hir_id()).is_empty()
            && use_tree.prefix.segments.first().is_some_and(|first| {
                matches!(first.ident.name, kw::Crate | kw::PathRoot)
                    || first
                        .res
                        .mod_def_id()
                        .is_some_and(|id| !id.is_local() && id.is_crate_root())
            }) {
            group_span.or_else(|| {
                matches!(path_match, PathMatch::Mod)
                    .then(|| single_import_span(use_tree, self.source_module))
                    .flatten()
            })
        } else {
            None
        };
        Some((span, note_span, msg, self.source_module, import))
    }

    fn match_use_tree<'a>(
        &'a self,
        prefix_syms: &[Symbol],
        use_tree: &'a UseTree<'tcx>,
    ) -> Option<(PathMatch<'a>, Span, Option<Span>)> {
        let mut use_syms = prefix_syms.to_vec();

        use_syms.extend(
            use_tree
                .prefix
                .segments
                .iter()
                .map(|segment| segment.ident.name),
        );

        if let UseKind::Nested { items } = use_tree.kind {
            return items.iter().find_map(|(nested_use_tree, ..)| {
                let (path_match, leaf_span, group_span) =
                    self.match_use_tree(&use_syms, nested_use_tree)?;
                let group_span = group_span.or_else(|| {
                    (matches!(nested_use_tree.kind, UseKind::Single(_))
                        && use_tree.prefix.segments.last().is_some_and(|segment| {
                            segment.res.mod_def_id() == Some(self.source_module)
                        }))
                    .then(|| simple_import_group_span(self.cx, use_tree, items))
                    .flatten()
                });
                Some((path_match, leaf_span, group_span))
            });
        }

        // Ignore underscore imports, including those within a nested use tree.
        if matches!(use_tree.kind, UseKind::Single(ident) if ident.name.as_str() == "_") {
            return None;
        }

        let use_path = use_tree.prefix;
        let local_owner_path = if use_path.res.iter().flatten().copied().any(is_local) {
            let local_def_id = self
                .enclosing_scope_hir_id
                .and_then(|hir_id| get_owner(self.cx.tcx, hir_id))
                .map_or(CRATE_DEF_ID, |owner| owner.def_id().def_id);
            self.cx.get_def_path(local_def_id.into())
        } else {
            Vec::new()
        };
        // In `use path::{self, item}`, `self` imports `path` itself. Unlike a
        // plain `use path::self`, lowering keeps the relative `self` segment.
        if matches!(use_tree.kind, UseKind::Single(_))
            && use_path
                .segments
                .last()
                .is_some_and(|segment| segment.ident.name == kw::SelfLower)
        {
            use_syms.pop();
        }
        let syms = local_owner_path
            .into_iter()
            .chain(use_syms)
            .collect::<Vec<_>>();
        let path_match = match use_tree.kind {
            UseKind::Single(_) => {
                if let Some(matched_prefix) = match_path_prefix(use_path, self.path) {
                    Some(PathMatch::Prefix(matched_prefix))
                } else if !syms.is_empty() && syms[..syms.len() - 1] == *self.syms_mod {
                    Some(PathMatch::Mod)
                } else {
                    None
                }
            }
            UseKind::Glob => (syms == self.syms_mod).then_some(PathMatch::Mod),
            UseKind::Nested { .. } => None,
        };
        let path_match = path_match?;
        let use_path_is_trait = use_path
            .res
            .iter()
            .flatten()
            .any(|res| matches!(res, Res::Def(DefKind::Trait, _)));
        // A trait import must match a prefix of the qualified path exactly.
        if use_path_is_trait && !matches!(path_match, PathMatch::Prefix(_)) {
            return None;
        }
        Some((path_match, use_path.span, None))
    }
}

fn is_local(res: Res) -> bool {
    res.opt_def_id().is_some_and(DefId::is_local)
}

fn get_owner(tcx: TyCtxt<'_>, hir_id: HirId) -> Option<OwnerNode<'_>> {
    std::iter::once(tcx.hir_node(hir_id))
        .chain(tcx.hir_parent_iter(hir_id).map(|(_, node)| node))
        .find_map(Node::as_owner)
}

fn match_path_prefix<'hir>(
    use_path: &'hir UsePath<'_>,
    path: &'hir Path<'hir>,
) -> Option<&'hir [PathSegment<'hir>]> {
    // smoelius: `skip(1)` to prevent matching `path`'s first segment.
    for (i, segment) in path.segments.iter().enumerate().skip(1).rev() {
        if use_path
            .res
            .iter()
            .flatten()
            .any(|res| res.opt_def_id().is_some() && res.opt_def_id() == segment.res.opt_def_id())
        {
            return Some(&path.segments[..=i]);
        }
    }
    None
}

fn path_to_string<'hir>(path: impl IntoIterator<Item = &'hir Symbol>) -> String {
    path.into_iter()
        .map(Symbol::as_str)
        .collect::<Vec<_>>()
        .join("::")
}

#[test]
fn ui() {
    dylint_testing::ui_test_example(env!("CARGO_PKG_NAME"), "ui");
}

#[test]
fn machine_applicable_paths_compile_and_lint_cleanly() {
    dylint_testing::ui::Test::src_base(env!("CARGO_PKG_NAME"), "ui_fix")
        .rustc_flags([
            "--edition=2024",
            "-F",
            "unused_imports",
            "-D",
            "inconsistent_qualification",
        ])
        .run();
}
