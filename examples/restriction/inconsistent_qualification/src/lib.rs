#![feature(rustc_private)]
#![warn(unused_extern_crates)]

extern crate rustc_errors;
extern crate rustc_hir;
extern crate rustc_middle;
extern crate rustc_span;

use clippy_utils::{diagnostics::span_lint_and_then, in_automatically_derived};
use rustc_errors::Applicability;
use rustc_hir::{
    Block, ExprKind, HirId, Item, ItemKind, Node, OwnerNode, Pat, PatKind, Path, PathSegment,
    StmtKind, UseKind, UsePath, UseTree,
    def::{DefKind, Namespace, Res},
    def_id::{CRATE_DEF_ID, DefId},
    intravisit::{Visitor, walk_item},
};
use rustc_lint::{LateContext, LateLintPass, LintContext, builtin::UNUSED_IMPORTS};
use rustc_middle::ty::TyCtxt;
use rustc_span::{Ident, Span, Symbol, symbol::kw};

dylint_linting::declare_late_lint! {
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
    /// - Qualifications required for disambiguation still produce a warning without a fix.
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
    /// fn main() {
    ///     assert_eq!(
    ///         std::env::var("LD_PRELOAD"),
    ///         Err(std::env::VarError::NotPresent)
    ///     );
    /// }
    /// ```
    pub INCONSISTENT_QUALIFICATION,
    Warn,
    "inconsistent qualification of module items"
}

impl<'tcx> LateLintPass<'tcx> for InconsistentQualification {
    fn check_path(&mut self, cx: &LateContext<'tcx>, path: &Path<'tcx>, hir_id: HirId) {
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
            && let Some((span, note_span, note)) = find_qualification(cx, path, hir_id)
        {
            span_lint_and_then(
                cx,
                INCONSISTENT_QUALIFICATION,
                span,
                "inconsistent qualification",
                |diag| {
                    diag.span_note(note_span, note);
                    if let Some((edit_span, replacement)) = shorten_path(cx, path, hir_id, span) {
                        diag.span_suggestion(
                            edit_span,
                            "use the name in scope",
                            replacement,
                            Applicability::MachineApplicable,
                        );
                    }
                },
            );
        }
    }
}

fn find_qualification(
    cx: &LateContext<'_>,
    path: &Path<'_>,
    hir_id: HirId,
) -> Option<(Span, Span, String)> {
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
) -> Option<(Span, String)> {
    let tcx = cx.tcx;
    let module = tcx.parent_module(hir_id);
    let scopes: Vec<_> = tcx
        .hir_parent_iter(hir_id)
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
        .collect();
    let first = path.segments.first()?;
    let module_children = tcx.module_children_local(module.to_local_def_id());
    // Removing a qualifier can remove the last use of its import, causing a
    // compilation error when unused imports are denied.
    if module_children.iter().any(|child| {
        child.ident.name == first.ident.name
            && child.reexport_chain.iter().any(|reexport| {
                reexport.id().is_some_and(|id| {
                    let span = tcx.def_span(id);
                    !span.is_dummy() && !span.from_expansion()
                })
            })
    }) || scopes.iter().any(|node| {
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
                    .any(|(name, ..)| name.name == first.ident.name),
                ItemKind::ExternCrate(_, name) => name.name == first.ident.name,
                _ => false,
            }
        })
    }) {
        return None;
    }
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
                || !binding_is_visible(tcx, &scopes, module.to_def_id(), ident, res)
            {
                continue;
            }
            let mut segments = path.segments[i..].to_vec();
            segments[0].ident = ident;
            let shortened = Path {
                segments: &segments,
                ..*path
            };
            if find_qualification(cx, &shortened, hir_id).is_none() {
                return Some((edit_span, ident.to_string()));
            }
        }
    }
    None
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
                        if import_is_expected_unused(tcx, item.hir_id())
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
                        import_is_expected_unused(tcx, tcx.local_def_id_to_hir_id(id))
                    })
                })
        })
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
    diagnostic: Option<(Span, Span, String)>,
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
            && let ItemKind::Use(use_tree) = &item.kind
            && let Some((path_match, leaf_span)) = self.match_use_tree(&[], use_tree)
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
            self.diagnostic = Some((span, note_span, msg));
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
    ) -> Option<(PathMatch<'a>, Span)> {
        let mut use_syms = prefix_syms.to_vec();

        use_syms.extend(
            use_tree
                .prefix
                .segments
                .iter()
                .map(|segment| segment.ident.name),
        );

        if let UseKind::Nested { items } = use_tree.kind {
            return items
                .iter()
                .find_map(|(nested_use_tree, ..)| self.match_use_tree(&use_syms, nested_use_tree));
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
        Some((path_match, use_path.span))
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
