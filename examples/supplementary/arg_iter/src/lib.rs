#![feature(rustc_private)]
#![warn(unused_extern_crates)]

extern crate rustc_attr_ir;
extern crate rustc_errors;
extern crate rustc_hir;
extern crate rustc_middle;
extern crate rustc_span;

use clippy_utils::{diagnostics::span_lint_and_then, is_trait_impl_item, source::indent_of};
use rustc_attr_ir::{AttributeKind, LangItem};
use rustc_errors::Applicability;
use rustc_hir::{
    BindingMode, Body, Constness, Expr, ExprKind, FnDecl, GenericBound, GenericParamKind, HirId,
    Node, PatKind, Path, QPath,
    def::{DefKind, Namespace, Res},
    intravisit::FnKind,
};
use rustc_lint::{LateContext, LateLintPass};
use rustc_middle::{middle::resolve::Reexport, ty};
use rustc_span::{
    Span,
    def_id::{CRATE_DEF_ID, DefId, LocalDefId},
    symbol::sym,
};

dylint_linting::declare_late_lint! {
    /// ### What it does
    ///
    /// Checks for functions that take `Iterator` trait bounds when they could use `IntoIterator`
    /// instead.
    ///
    /// ### Why is this bad?
    ///
    /// Using `IntoIterator` makes functions more flexible by allowing them to accept more types
    /// like arrays, slices, and `Vec` without requiring explicit `.iter()` calls. This often makes
    /// the API easier to use.
    ///
    /// ### Example
    ///
    /// ```rust
    /// // Bad: Requires caller to call .iter() on Vec, slice, etc.
    /// fn process_bad<I: Iterator<Item = u32>>(iter: I) {
    ///     for item in iter {
    ///         // ...
    ///     }
    /// }
    /// ```
    ///
    /// Good: Accepts Vec, slice, etc. directly.
    ///
    /// ```rust
    /// fn process_good<I: IntoIterator<Item = u32>>(iterable: I) {
    ///     for item in iterable { // .into_iter() is implicitly called
    ///         // ...
    ///     }
    /// }
    /// ```
    ///
    /// This lint ignores cases where the parameter is also bounded by other traits (besides the
    /// implicit `Sized`), as `IntoIterator` might not be suitable.
    ///
    /// ```rust
    /// fn complex_bound<I: Iterator + Clone>(iter: I) { // Ok
    ///     // ...
    /// }
    /// ```

    pub ARG_ITER,
    Warn,
    "functions taking `Iterator` trait bounds when `IntoIterator` would be more flexible"
}

impl<'tcx> LateLintPass<'tcx> for ArgIter {
    fn check_fn(
        &mut self,
        cx: &LateContext<'tcx>,
        kind: FnKind<'tcx>,
        decl: &'tcx FnDecl<'tcx>,
        body: &'tcx Body<'tcx>,
        span: Span,
        id: LocalDefId,
    ) {
        let tcx = cx.tcx;
        let hir_id = tcx.local_def_id_to_hir_id(id);
        if span.from_expansion()
            || kind.header().is_none_or(|header| {
                header.is_async() || matches!(header.constness, Constness::Const { .. })
            })
            || is_trait_impl_item(cx, hir_id)
            || matches!(tcx.hir_node(hir_id), Node::TraitItem(_))
            || tcx
                .hir_attrs(HirId::make_owner(CRATE_DEF_ID))
                .iter()
                .any(|attr| {
                    matches!(
                        attr,
                        rustc_attr_ir::Attribute::Parsed(AttributeKind::NoCore)
                    )
                })
        {
            return;
        }

        let Some(generics) = tcx.hir_get_generics(id) else {
            return;
        };
        let sig = tcx.fn_sig(id).skip_binder().skip_binder();

        for (index, &input) in sig.inputs().iter().enumerate() {
            let ty::Param(param) = input.kind() else {
                continue;
            };
            let Some(generic) = generics
                .params
                .iter()
                .find(|generic| generic.name.ident().name == param.name)
            else {
                continue;
            };
            let mut bounds = generics.bounds_for_param(generic.def_id);
            let Some(bound) = bounds.next() else {
                continue;
            };
            let [GenericBound::Trait(trait_bound)] = bound.bounds else {
                continue;
            };
            let path = trait_bound.trait_ref.path;
            if bounds.next().is_some()
                || path.res.opt_def_id() != tcx.lang_items().iterator_trait()
                || !generic_is_independent(
                    cx,
                    hir_id,
                    generic.def_id,
                    decl.inputs[index].span,
                    bound.bounded_ty.span,
                )
            {
                continue;
            }
            let Some(bound_edit) = iterator_bound_edit(cx, hir_id, path) else {
                continue;
            };
            let Some(mut edits) = body_edits(cx, body, index, sig.inputs()) else {
                continue;
            };
            edits.insert(0, bound_edit);
            if edits
                .iter()
                .any(|(edit, _)| edit.from_expansion() || !span.contains(*edit))
            {
                continue;
            }

            span_lint_and_then(
                cx,
                ARG_ITER,
                decl.inputs[index].span,
                "parameter type has `Iterator` bound",
                |diag| {
                    diag.multipart_suggestion(
                    format!("consider using `IntoIterator` instead of `Iterator` for parameter `{}`", param.name),
                    edits,
                    Applicability::MachineApplicable,
                );
                },
            );
        }
    }
}

fn iterator_bound_edit(
    cx: &LateContext<'_>,
    owner: HirId,
    path: &Path<'_>,
) -> Option<(Span, String)> {
    let tcx = cx.tcx;
    let (segment, prefix) = path.segments.split_last()?;
    let into_iterator = tcx.get_diagnostic_item(sym::IntoIterator)?;
    if let Some(module) = prefix.last() {
        let Res::Def(DefKind::Mod, module) = module.res else {
            return None;
        };
        let children = module.as_local().map_or_else(
            || tcx.module_children(module),
            |module| tcx.module_children_local(module),
        );
        let containing_module = tcx.parent_module(owner).to_def_id();
        return children
            .iter()
            .any(|child| {
                child.ident.name == sym::IntoIterator
                    && child.res.opt_def_id() == Some(into_iterator)
                    && child.vis.is_accessible_from(containing_module, tcx)
            })
            .then(|| (segment.ident.span, "IntoIterator".to_owned()));
    }

    let module = tcx.parent_module(owner).to_local_def_id();
    let children = tcx.module_children_local(module);
    // Replacing an imported Iterator could leave the import unused.
    if segment.ident.name != sym::Iterator
        || children.iter().any(|child| {
            child.ident.name == sym::Iterator && child.res.ns() == Some(Namespace::TypeNS)
        })
        || std::iter::once((owner, tcx.hir_node(owner)))
            .chain(tcx.hir_parent_iter(owner))
            .any(|(_, node)| {
                matches!(node, Node::Block(_))
                    || node.generics().is_some_and(|generics| {
                        generics.params.iter().any(|param| {
                            param.name.ident().name == sym::IntoIterator
                                && matches!(param.kind, GenericParamKind::Type { .. })
                        })
                    })
            })
        || tcx
            .resolutions(())
            .ambig_module_children
            .get(&module)
            .is_some_and(|children| {
                children.iter().any(|child| {
                    child.main.ident.name == sym::IntoIterator
                        && child.main.res.ns() == Some(Namespace::TypeNS)
                })
            })
    {
        return None;
    }

    if let Some(child) = children.iter().find(|child| {
        child.ident.name == sym::IntoIterator && child.res.ns() == Some(Namespace::TypeNS)
    }) {
        return (child.res.opt_def_id() == Some(into_iterator))
            .then(|| (segment.ident.span, "IntoIterator".to_owned()));
    }

    // The extern prelude takes precedence over the standard library prelude.
    if tcx.features().prelude_import()
        || tcx
            .sess
            .opts
            .externs
            .get(sym::IntoIterator.as_str())
            .is_some()
        || tcx.module_children_local(CRATE_DEF_ID).iter().any(|child| {
            child.ident.name == sym::IntoIterator
                && child
                    .reexport_chain
                    .iter()
                    .any(|reexport| matches!(reexport, Reexport::ExternCrate(_)))
        })
        || tcx.hir_parent_id_iter(owner).any(|id| {
            tcx.hir_attrs(id).iter().any(|attr| {
                matches!(
                    attr,
                    rustc_attr_ir::Attribute::Parsed(AttributeKind::NoImplicitPrelude)
                )
            })
        })
    {
        return None;
    }

    Some((segment.ident.span, "IntoIterator".to_owned()))
}

fn generic_is_independent(
    cx: &LateContext<'_>,
    owner: HirId,
    generic: LocalDefId,
    input: Span,
    bound: Span,
) -> bool {
    cx.tcx
        .hir_owner_nodes(owner.owner)
        .nodes
        .iter()
        .all(|entry| match entry.node {
            Node::PathSegment(segment)
                if segment.res == Res::Def(DefKind::TyParam, generic.to_def_id()) =>
            {
                input.contains(segment.ident.span) || bound.contains(segment.ident.span)
            }
            Node::PreciseCapturingNonLifetimeArg(arg) => {
                arg.res.opt_def_id() != Some(generic.to_def_id())
            }
            _ => true,
        })
}

fn body_edits<'tcx>(
    cx: &LateContext<'tcx>,
    body: &'tcx Body<'tcx>,
    index: usize,
    inputs: &[ty::Ty<'tcx>],
) -> Option<Vec<(Span, String)>> {
    let pat = body.params.get(index)?.pat;
    let PatKind::Binding(mode @ (BindingMode::NONE | BindingMode::MUT), binding, ident, None) =
        pat.kind
    else {
        return None;
    };
    let tcx = cx.tcx;
    let mut edits = Vec::new();
    let mut uses = 0;
    let mut conversion = None;
    let mut borrows = false;
    let mut mutable = false;
    for entry in &tcx.hir_owner_nodes(binding.owner).nodes {
        let Node::Expr(expr) = entry.node else {
            continue;
        };
        if !matches!(expr.kind, ExprKind::Path(QPath::Resolved(None, path)) if path.res == Res::Local(binding))
        {
            continue;
        }
        uses += 1;
        let consumer = iterator_consumer(cx, expr)?;
        if tcx.trait_of_assoc(consumer) == tcx.lang_items().iterator_trait() {
            conversion = Some(expr.span);
            let receiver = tcx.fn_sig(consumer).skip_binder().skip_binder().inputs()[0];
            if let ty::Ref(_, _, mutability) = receiver.kind() {
                borrows = true;
                mutable |= mutability.is_mut();
            }
        }
    }
    if mode == BindingMode::MUT {
        let prefix = pat.span.with_hi(ident.span.lo());
        let text = tcx.sess.source_map().span_to_snippet(prefix).ok()?;
        if text.trim_end() != "mut" {
            return None;
        }
        edits.push((prefix, String::new()));
    }
    if let Some(conversion) = conversion {
        if uses == 1 && !borrows {
            edits.push((conversion.shrink_to_hi(), ".into_iter()".to_owned()));
        } else {
            // The shadow binding drops before the parameters. Preserve their drop order.
            if inputs[index + 1..]
                .iter()
                .any(|ty| ty.needs_drop(tcx, cx.typing_env()))
            {
                return None;
            }
            let ExprKind::Block(block, None) = body.value.kind else {
                return None;
            };
            let first = block
                .stmts
                .first()
                .map(|stmt| stmt.span)
                .or_else(|| block.expr.map(|expr| expr.span))?;
            let sm = tcx.sess.source_map();
            let insertion = block
                .span
                .with_lo(block.span.lo() + rustc_span::BytePos(1))
                .shrink_to_lo();
            let gap = sm.span_to_snippet(insertion.with_hi(first.lo())).ok()?;
            // Do not insert a statement before an inner attribute.
            if gap.contains('#') {
                return None;
            }
            let separator = if gap.contains('\n') {
                let spaces = indent_of(sm, first)?;
                format!("\n{}", " ".repeat(spaces))
            } else {
                " ".to_owned()
            };
            let mutable = if mutable { "mut " } else { "" };
            edits.push((
                insertion,
                format!("{separator}let {mutable}{ident} = {ident}.into_iter();"),
            ));
        }
    }
    Some(edits)
}

fn iterator_consumer(cx: &LateContext<'_>, expr: &Expr<'_>) -> Option<DefId> {
    let tcx = cx.tcx;
    let Node::Expr(parent) = tcx.parent_hir_node(expr.hir_id) else {
        return None;
    };
    if let ExprKind::Call(callee, args) = parent.kind
        && let ExprKind::Path(ref path) = callee.kind
        && let Some(def_id) = cx.qpath_res(path, callee.hir_id).opt_def_id()
        && let Some(index) = args.iter().position(|arg| arg.hir_id == expr.hir_id)
        && (tcx.is_lang_item(def_id, LangItem::IntoIterIntoIter)
            || accepts_into_iterator(cx, def_id, index))
    {
        return Some(def_id);
    }
    if let ExprKind::MethodCall(_, receiver, _, _) = parent.kind
        && receiver.hir_id == expr.hir_id
        && let Some(method) = cx.typeck_results().type_dependent_def_id(parent.hir_id)
        && let Some(trait_id) = tcx.trait_of_assoc(method)
        && (Some(trait_id) == tcx.get_diagnostic_item(sym::IntoIterator)
            || Some(trait_id) == tcx.lang_items().iterator_trait())
    {
        return Some(method);
    }
    None
}

fn accepts_into_iterator(cx: &LateContext<'_>, callee: DefId, index: usize) -> bool {
    let tcx = cx.tcx;
    if tcx.def_kind(callee) != DefKind::Fn {
        return false;
    }
    let sig = tcx.fn_sig(callee).skip_binder().skip_binder();
    let Some(&input) = sig.inputs().get(index) else {
        return false;
    };
    if !matches!(input.kind(), ty::Param(_))
        || sig
            .inputs()
            .iter()
            .enumerate()
            .any(|(i, ty)| i != index && ty.walk().any(|arg| arg.as_type() == Some(input)))
        || sig.output().walk().any(|arg| arg.as_type() == Some(input))
    {
        return false;
    }
    let mut into_iterator = false;
    for &(clause, _) in tcx.clauses_of(callee).clauses {
        match clause.kind().skip_binder() {
            ty::ClauseKind::Trait(predicate) if predicate.self_ty() == input => {
                let trait_id = predicate.def_id();
                if Some(trait_id) == tcx.get_diagnostic_item(sym::IntoIterator) {
                    into_iterator = true;
                } else if Some(trait_id) != tcx.lang_items().sized_trait() {
                    return false;
                }
            }
            ty::ClauseKind::Trait(predicate)
                if !predicate
                    .trait_ref
                    .args
                    .iter()
                    .any(|arg| arg.walk().any(|arg| arg.as_type() == Some(input))) => {}
            ty::ClauseKind::Projection(predicate)
                if matches!(predicate.projection_term.kind, ty::AliasTermKind::ProjectionTy { def_id } if Some(def_id) == tcx.get_diagnostic_item(sym::IntoIteratorItem))
                    && predicate.projection_term.self_ty() == input
                    && !predicate
                        .term
                        .walk()
                        .any(|arg| arg.as_type() == Some(input)) => {}
            _ => return false,
        }
    }
    into_iterator
}

#[test]
fn machine_applicable_edits_compile_and_leave_no_findings() {
    dylint_testing::ui::Test::src_base(env!("CARGO_PKG_NAME"), "ui")
        .rustc_flags(["--edition=2024", "-Darg_iter", "-Dwarnings"])
        .run();
}
