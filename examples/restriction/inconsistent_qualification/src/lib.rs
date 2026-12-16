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
    Block, ExprKind, HirId, Item, ItemKind, Node, OwnerNode, Pat, PatKind, Path, PathSegment,
    StmtKind, UseKind, UsePath, UseTree,
    def::{DefKind, Namespace, Res},
    def_id::{CRATE_DEF_ID, DefId, LocalModId},
    intravisit::{Visitor, walk_item},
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
    collections::{BTreeSet, HashMap, HashSet},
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
    /// Checks that a module's items are either imported or qualified with the module's path, but
    /// not both.
    ///
    /// ### Why is this bad?
    ///
    /// Mixing the two styles can lead to confusing code.
    ///
    /// ### Known problems
    ///
    /// - Re-exports may not be handled correctly.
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
    /// Instead, either use:
    ///
    /// ```rust
    /// use std::env::{var, VarError};
    /// fn main() {
    ///     assert_eq!(var("LD_PRELOAD"), Err(VarError::NotPresent));
    /// }
    /// ```
    ///
    /// Or use:
    ///
    /// ```rust
    /// assert_eq!(
    ///     std::env::var("LD_PRELOAD"),
    ///     Err(std::env::VarError::NotPresent)
    /// );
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
}

impl<'tcx> LateLintPass<'tcx> for InconsistentQualification {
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
        if !path.span.from_expansion()
            && !in_automatically_derived(cx.tcx, hir_id)
            && !cx
                .tcx
                .hir_parent_iter(hir_id)
                .any(|(hir_id, _)| cx.tcx.hir_span(hir_id).in_derive_expansion())
            && !matches!(
                cx.tcx.hir_node(hir_id),
                Node::Item(Item {
                    kind: ItemKind::Use(..),
                    ..
                }) | Node::NestedUseTree(_)
            )
            && let Some((span, note_span, note, source_module, import_span)) =
                find_qualification(cx, path, hir_id)
        {
            let applicability = macro_applicability(
                cx.tcx,
                hir_id,
                path.span,
                self.macro_arguments
                    .lock()
                    .unwrap()
                    .get(&source_start(cx.sess(), path.span))
                    .map(Vec::as_slice),
            );
            let shortening = shorten_path(cx, path, hir_id, span);
            let import = if shortening.is_none() {
                additional_import(cx, path, hir_id, span, source_module, import_span)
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
            collect_use_names(
                tree,
                module,
                &mut self.used_names,
                &mut self.globbed_modules,
            );
        }
    }

    fn check_crate_post(&mut self, cx: &LateContext<'tcx>) {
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

fn find_qualification(
    cx: &LateContext<'_>,
    path: &Path<'_>,
    hir_id: HirId,
) -> Option<(Span, Span, String, DefId, Option<Span>)> {
    // Check only modules present in the path, not all ancestors of the resolved item.
    for mod_def_id in path
        .segments
        .iter()
        .rev()
        .filter_map(|segment| segment.res.mod_def_id())
    {
        let syms_mod = cx.get_def_path(mod_def_id);
        // smoelius: Iterate over all enclosing scopes.
        let mut current_hir_id = hir_id;
        loop {
            let enclosing_scope_hir_id = cx.tcx.hir_get_enclosing_scope(current_hir_id);
            let mut visitor = UseVisitor {
                cx,
                enclosing_scope_hir_id,
                path,
                syms_mod: &syms_mod,
                source_module: mod_def_id,
                path_hir_id: hir_id,
                diagnostic: None,
            };
            if let Some(enclosing_scope_hir_id) = enclosing_scope_hir_id {
                let node = cx.tcx.hir_node(enclosing_scope_hir_id);
                visitor.visit_scope(node);
                current_hir_id = enclosing_scope_hir_id;
            } else {
                let parent_module_local_def_id = cx.tcx.parent_module(hir_id);
                let parent_module = cx.tcx.hir_get_module(parent_module_local_def_id);
                visitor.visit_mod(parent_module.0, parent_module.1, parent_module_local_def_id);
            }
            if visitor.diagnostic.is_some() {
                return visitor.diagnostic;
            }
            if enclosing_scope_hir_id.is_none() {
                break;
            }
        }
    }
    None
}

fn shorten_path(
    cx: &LateContext<'_>,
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
            if find_qualification(cx, &shortened, hir_id).is_some() {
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
    if find_qualification(cx, &shortened, hir_id).is_some() {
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
        && (destination.is_empty()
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
            if source_map
                .span_to_snippet(item.span)
                .ok()?
                .trim_end_matches(';')
                > statement.trim_end_matches(';')
            {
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
                        | DefKind::Fn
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
    let names = names.into_iter().collect::<Vec<_>>().join(", ");
    let import = if !statements.is_empty() {
        statements.into_iter().collect::<String>()
    } else if import_span.is_empty() {
        format!("{names}, ")
    } else {
        let original = cx.sess().source_map().span_to_snippet(import_span).ok()?;
        format!("{{{original}, {names}}}")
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

struct UseVisitor<'cx, 'tcx, 'syms> {
    cx: &'cx LateContext<'tcx>,
    enclosing_scope_hir_id: Option<HirId>,
    path: &'cx Path<'cx>,
    syms_mod: &'syms [Symbol],
    source_module: DefId,
    path_hir_id: HirId,
    diagnostic: Option<(Span, Span, String, DefId, Option<Span>)>,
}

enum PathMatch<'hir> {
    Prefix(&'hir [PathSegment<'hir>]),
    Mod,
}

impl<'tcx> Visitor<'tcx> for UseVisitor<'_, 'tcx, '_> {
    type NestedFilter = rustc_middle::hir::nested_filter::All;

    fn maybe_tcx(&mut self) -> Self::MaybeTyCtxt {
        self.cx.tcx
    }

    fn visit_item(&mut self, item: &'tcx Item) {
        if self.diagnostic.is_some() {
            return;
        }

        if !item.span.from_expansion()
            && self.cx.tcx.hir_get_enclosing_scope(item.hir_id()) == self.enclosing_scope_hir_id
            && !conditionally_imported(self.cx.tcx, item.hir_id(), self.path_hir_id)
            && let ItemKind::Use(use_tree) = &item.kind
            && let Some((path_match, leaf_span, group_span)) = self.match_use_tree(&[], use_tree)
        {
            let (span, msg) = match path_match {
                PathMatch::Prefix(matched_prefix) => {
                    let span = matched_prefix
                        .first()
                        .unwrap()
                        .ident
                        .span
                        .with_hi(matched_prefix.last().unwrap().ident.span.hi());
                    let path =
                        path_to_string(matched_prefix.iter().map(|segment| &segment.ident.name));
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
            self.diagnostic = Some((span, note_span, msg, self.source_module, import));
        }
        walk_item(self, item);
    }
}

// smoelius: `visit_scope` is based on the source of:
// https://doc.rust-lang.org/nightly/nightly-rustc/rustc_middle/hir/map/struct.Map.html#method.get_enclosing_scope
// Does something similar already exist and I am just not seeing it?
impl<'tcx> UseVisitor<'_, 'tcx, '_> {
    fn visit_scope(&mut self, node: Node<'tcx>) {
        match node {
            Node::Item(item) => self.visit_item(item),
            Node::ForeignItem(foreign_item) => self.visit_foreign_item(foreign_item),
            Node::TraitItem(trait_item) => self.visit_trait_item(trait_item),
            Node::ImplItem(impl_item) => self.visit_impl_item(impl_item),
            Node::Block(block) => self.visit_block(block),
            _ => {
                panic!("Unexpected node: {node:?}")
            }
        }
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
                    .then(|| nested_use_tree.prefix.span.shrink_to_lo())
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
