#![feature(rustc_private)]
#![cfg_attr(dylint_lib = "general", allow(crate_wide_allow))]
#![cfg_attr(
    dylint_lib = "inconsistent_qualification",
    allow(inconsistent_qualification)
)]
#![warn(unused_extern_crates)]

extern crate rustc_attr_ir;
extern crate rustc_errors;
extern crate rustc_hir;
extern crate rustc_middle;
extern crate rustc_span;

use clippy_utils::{
    diagnostics::span_lint_and_sugg,
    get_parent_expr, is_adjusted,
    paths::{PathNS, lookup_path},
    res::{MaybeDef, MaybeResPath},
    source::trim_span,
    sym,
    ty::is_copy,
};
use rustc_attr_ir::{Attribute, AttributeKind};
use rustc_errors::Applicability;
use rustc_hir::{
    BindingMode, Expr, ExprKind, FnRetTy, GenericParamKind, HirId, ItemKind, Node, PatKind, Safety,
    StmtKind, TyKind,
    def::{DefKind, Namespace},
    def_id::DefId,
};
use rustc_lint::{LateContext, LateLintPass, LintContext};
use rustc_middle::ty::{
    self, ClosureArgs, FnSig, GenericArg, GenericArgKind, Region, RegionKind, Ty, TyCtxt,
    TypeVisitableExt, fast_reject::DeepRejectCtxt,
};
use rustc_span::{Ident, Symbol, kw};
use std::ops::ControlFlow;

use rustc_middle::ty::adjustment::{
    Adjust, Adjustment, AutoBorrow, AutoBorrowMutability, DerefAdjustKind,
};

dylint_linting::declare_late_lint! {
    #[doc = include_str!("../README.md")]
    pub REF_AWARE_REDUNDANT_CLOSURE_FOR_METHOD_CALLS,
    Warn,
    "a ref-aware fork of `redundant_closure_for_method_calls`"
}

impl<'tcx> LateLintPass<'tcx> for RefAwareRedundantClosureForMethodCalls {
    fn check_expr(&mut self, cx: &LateContext<'tcx>, expr: &'tcx Expr<'_>) {
        let body = if let ExprKind::Closure(c) = expr.kind
            && c.fn_decl
                .inputs
                .iter()
                .all(|ty| matches!(ty.kind, TyKind::Infer(())))
            && matches!(c.fn_decl.output, FnRetTy::DefaultReturn(_))
            && !expr.span.from_expansion()
        {
            cx.tcx.hir_body(c.body)
        } else {
            return;
        };

        let typeck = cx.typeck_results();
        let closure = if let ty::Closure(_, closure_subs) = typeck.expr_ty(expr).kind() {
            closure_subs.as_closure()
        } else {
            return;
        };

        let (ExprKind::MethodCall(path, receiver, [], _), [param]) = (body.value.kind, body.params)
        else {
            return;
        };
        if let PatKind::Binding(BindingMode::NONE | BindingMode::MUT, id, _, None) = param.pat.kind
            && !is_adjusted(cx, body.value)
            && receiver.res_local_id() == Some(id)
            && let Some(method_name) =
                method_name_from_adjustments(cx, typeck.expr_adjustments(receiver))
            && let Some(parent_expr) = get_parent_expr(cx, expr)
            && let ExprKind::MethodCall(combinator, parent_receiver, [closure_arg], span) =
                parent_expr.kind
            && closure_arg.hir_id == expr.hir_id
            && matches!(combinator.ident.name, sym::map | sym::and_then)
            && !parent_expr.span.from_expansion()
            && !parent_receiver.span.from_expansion()
            && unambiguous_scope(cx, expr.hir_id)
            && let parent_receiver_ty = cx.typeck_results().expr_ty(parent_receiver)
            && parent_receiver_ty.is_diag_item(cx, sym::Option)
            && path.args.is_none()
            && let Some(method_def_id) = typeck.type_dependent_def_id(body.value.hir_id)
            && stable(cx.tcx, method_def_id)
            && check_sig(
                cx,
                closure,
                cx.tcx.fn_sig(method_def_id).skip_binder().skip_binder(),
            )
        {
            let parent_method_call_span = trim_span(
                cx.sess().source_map(),
                span.with_lo(parent_receiver.span.hi()),
            );
            let Some(name) = get_ufcs_type_name(cx, expr, method_def_id) else {
                return;
            };
            if !projection_is_safe(cx, parent_receiver, parent_receiver_ty, method_name) {
                return;
            }
            let method = Ident::new(path.ident.name, expr.span);
            let combinator = combinator.ident.name;
            span_lint_and_sugg(
                cx,
                REF_AWARE_REDUNDANT_CLOSURE_FOR_METHOD_CALLS,
                parent_method_call_span,
                "redundant closure",
                "replace the closure with the method itself",
                format!(".{method_name}().{combinator}({name}::{method})"),
                Applicability::MachineApplicable,
            );
        }
    }
}

fn method_name_from_adjustments<'tcx>(
    cx: &LateContext<'tcx>,
    adjustments: &[Adjustment<'tcx>],
) -> Option<&'static str> {
    match adjustments {
        [
            Adjustment {
                kind: Adjust::Deref(DerefAdjustKind::Builtin),
                target,
            },
        ] if is_copy(cx, *target) => Some("copied"),
        [
            Adjustment {
                kind: Adjust::Borrow(AutoBorrow::Ref(mutability)),
                ..
            },
        ] => Some(match mutability {
            AutoBorrowMutability::Mut { .. } => "as_mut",
            AutoBorrowMutability::Not => "as_ref",
        }),
        _ => None,
    }
}

fn check_sig<'tcx>(
    cx: &LateContext<'tcx>,
    closure: ClosureArgs<TyCtxt<'tcx>>,
    call_sig: FnSig<'_>,
) -> bool {
    call_sig.safety() == Safety::Safe
        && !has_late_bound_to_non_late_bound_regions(
            cx.tcx
                .signature_unclosure(closure.sig(), Safety::Safe)
                .skip_binder(),
            call_sig,
        )
}

/// This walks through both signatures and checks for any time a late-bound region is expected by an
/// `impl Fn` type, but the target signature does not have a late-bound region in the same position.
///
/// This is needed because rustc is unable to late bind early-bound regions in a function signature.
fn has_late_bound_to_non_late_bound_regions(from_sig: FnSig<'_>, to_sig: FnSig<'_>) -> bool {
    fn check_region(from_region: Region<'_>, to_region: Region<'_>) -> bool {
        matches!(from_region.kind(), RegionKind::ReBound(..))
            && !matches!(to_region.kind(), RegionKind::ReBound(..))
    }

    fn check_subs(from_subs: &[GenericArg<'_>], to_subs: &[GenericArg<'_>]) -> bool {
        if from_subs.len() != to_subs.len() {
            return true;
        }
        for (from_arg, to_arg) in to_subs.iter().zip(from_subs) {
            match (from_arg.kind(), to_arg.kind()) {
                (GenericArgKind::Lifetime(from_region), GenericArgKind::Lifetime(to_region)) => {
                    if check_region(from_region, to_region) {
                        return true;
                    }
                }
                (GenericArgKind::Type(from_ty), GenericArgKind::Type(to_ty)) => {
                    if check_ty(from_ty, to_ty) {
                        return true;
                    }
                }
                (GenericArgKind::Const(_), GenericArgKind::Const(_)) => (),
                _ => return true,
            }
        }
        false
    }

    fn check_ty(from_ty: Ty<'_>, to_ty: Ty<'_>) -> bool {
        match (from_ty.kind(), to_ty.kind()) {
            (ty::Adt(_, from_subs), ty::Adt(_, to_subs)) => {
                check_subs(from_subs.as_slice(), to_subs.as_slice())
            }
            (ty::Array(from_ty, _), ty::Array(to_ty, _))
            | (ty::Slice(from_ty), ty::Slice(to_ty)) => check_ty(from_ty, to_ty),
            (ty::Ref(from_region, from_ty, _), ty::Ref(to_region, to_ty, _)) => {
                check_region(from_region, to_region) || check_ty(from_ty, to_ty)
            }
            (ty::Tuple(from_tys), ty::Tuple(to_tys)) => {
                from_tys.len() != to_tys.len()
                    || from_tys
                        .iter()
                        .zip(to_tys)
                        .any(|(from_ty, to_ty)| check_ty(from_ty, to_ty))
            }
            _ => from_ty.has_bound_regions(),
        }
    }

    let (from, to) = (from_sig.inputs_and_output, to_sig.inputs_and_output);
    assert_eq!(from.len(), to.len());
    from.iter()
        .zip(to)
        .any(|(from_ty, to_ty)| check_ty(from_ty, to_ty))
}

fn get_ufcs_type_name(cx: &LateContext<'_>, closure: &Expr<'_>, method: DefId) -> Option<String> {
    let tcx = cx.tcx;
    let item = tcx.associated_item(method);
    if !matches!(item.container, ty::AssocContainer::InherentImpl) {
        return None;
    }
    let impl_ty = tcx
        .type_of(item.container_id(tcx))
        .instantiate_identity()
        .skip_norm_wip();
    match impl_ty.kind() {
        ty::Adt(adt, _) => {
            let path = scoped_type_path(cx, closure, adt.did())?;
            // Type::method can be ambiguous across specialized inherent impls.
            let unique = tcx
                .inherent_impls(adt.did())
                .iter()
                .flat_map(|&imp| {
                    tcx.associated_items(imp)
                        .filter_by_name_unhygienic(item.name())
                })
                .count()
                == 1;
            unique.then_some(path)
        }
        ty::Bool | ty::Char | ty::Int(_) | ty::Uint(_) | ty::Float(_) | ty::Str => {
            let name = impl_ty.to_string();
            let symbol = Symbol::intern(&name);
            let module = tcx.parent_module(closure.hir_id).to_local_def_id();
            let shadowed = tcx.module_children_local(module).iter().any(|child| {
                child.ident.name == symbol && child.res.ns() == Some(Namespace::TypeNS)
            });
            (!shadowed).then_some(name)
        }
        _ => None,
    }
}

fn projection_is_safe<'tcx>(
    cx: &LateContext<'tcx>,
    receiver: &Expr<'_>,
    option: Ty<'tcx>,
    projection: &str,
) -> bool {
    if projection == "copied" {
        return true;
    }
    let ty::Adt(_, args) = option.kind() else {
        return false;
    };
    // Borrowing a place or an owning payload can change mutation or drop timing.
    if receiver.is_syntactic_place_expr() || !is_copy(cx, args.type_at(0)) {
        return false;
    }
    let tcx = cx.tcx;
    let method = Symbol::intern(projection);
    // Rust tries the by-value receiver first. For as_mut it also tries the
    // shared borrow before the inherent method's mutable borrow.
    let shared_option = Ty::new_imm_ref(tcx, tcx.lifetimes.re_erased, option);
    !tcx.all_traits_including_private().any(|trait_id| {
        tcx.associated_items(trait_id)
            .filter_by_name_unhygienic(method)
            .any(ty::AssocItem::is_method)
            && (trait_may_apply(tcx, trait_id, option)
                || (projection == "as_mut" && trait_may_apply(tcx, trait_id, shared_option)))
    })
}

fn trait_may_apply<'tcx>(tcx: TyCtxt<'tcx>, trait_id: DefId, receiver: Ty<'tcx>) -> bool {
    let reject = DeepRejectCtxt::relate_rigid_infer(tcx);
    tcx.for_each_relevant_impl(trait_id, receiver, |id| {
        let impl_ty = tcx.type_of(id).instantiate_identity().skip_norm_wip();
        if reject.types_may_unify(receiver, impl_ty) {
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    })
    .is_break()
}

fn scoped_type_path(cx: &LateContext<'_>, expr: &Expr<'_>, mut target: DefId) -> Option<String> {
    let tcx = cx.tcx;
    let module = tcx.parent_module(expr.hir_id);
    let children = tcx.module_children_local(module.to_local_def_id());
    let prelude = prelude_module(cx, expr.hir_id);
    let context = expr.span.ctxt().normalize_to_macros_2_0();
    let mut suffix = String::new();
    loop {
        if !stable(tcx, target) {
            return None;
        }
        if let Some(name) = children
            .iter()
            .filter(|child| child.ident.span.ctxt().normalize_to_macros_2_0() == context)
            .chain(prelude.into_iter().flat_map(|prelude| {
                tcx.module_children(prelude).iter().filter(|child| {
                    !children.iter().any(|local| {
                        local.ident.name == child.ident.name
                            && local.res.ns() == Some(Namespace::TypeNS)
                    })
                })
            }))
            .find_map(|child| {
                let name = child.ident.name;
                let mut imports = child.reexport_chain.iter().filter_map(|item| item.id());
                (name != kw::Underscore
                    && child.res.opt_def_id() == Some(target)
                    && imports.all(|id| stable(tcx, id)))
                .then(|| Ident::new(name, expr.span))
            })
        {
            return Some(format!("{name}{suffix}"));
        }

        if !target.is_local() {
            return None;
        }
        let Some(parent) = tcx.opt_parent(target) else {
            return Some(format!("crate{suffix}"));
        };
        if tcx.def_kind(parent) != DefKind::Mod
            || !tcx
                .visibility(target)
                .is_accessible_from(module.to_def_id(), tcx)
        {
            return None;
        }
        let name = tcx.item_name(target);
        if !tcx
            .module_children_local(parent.expect_local())
            .iter()
            .any(|child| {
                child.ident.name == name
                    && child.res.opt_def_id() == Some(target)
                    && child.ident.span.ctxt().normalize_to_macros_2_0() == context
            })
        {
            return None;
        }
        let name = Ident::new(name, expr.span);
        suffix.insert_str(0, &format!("::{name}"));
        target = parent;
    }
}

fn stable(tcx: TyCtxt<'_>, target: DefId) -> bool {
    tcx.lookup_deprecation(target).is_none()
        && tcx
            .lookup_stability(target)
            .is_none_or(|stability| !stability.is_unstable())
}

fn prelude_module(cx: &LateContext<'_>, hir_id: HirId) -> Option<DefId> {
    let tcx = cx.tcx;
    if tcx.hir_parent_iter(hir_id).any(|(id, _)| {
        tcx.hir_attrs(id)
            .iter()
            .any(|attr| matches!(attr, Attribute::Parsed(AttributeKind::NoImplicitPrelude)))
    }) {
        return None;
    }
    tcx.hir_root_module().item_ids.iter().find_map(|&id| {
        let item = tcx.hir_item(id);
        let ItemKind::Use(tree) = item.kind else {
            return None;
        };
        if !tcx
            .hir_attrs(item.hir_id())
            .iter()
            .any(|attr| matches!(attr, Attribute::Parsed(AttributeKind::PreludeImport)))
        {
            return None;
        }
        // The compiler-injected glob retains names but no resolutions in HIR.
        let segments = tree.prefix.segments;
        let path: Vec<_> = segments.iter().map(|part| part.ident.name).collect();
        let [prelude] = lookup_path(tcx, PathNS::Type, &path)[..] else {
            return None;
        };
        Some(prelude)
    })
}

fn unambiguous_scope(cx: &LateContext<'_>, hir_id: HirId) -> bool {
    let tcx = cx.tcx;
    let module = tcx.parent_module(hir_id).to_local_def_id();
    if tcx.features().prelude_import()
        || tcx
            .resolutions(())
            .ambig_module_children
            .contains_key(&module)
    {
        return false;
    }
    tcx.hir_parent_iter(hir_id)
        .take_while(|(_, node)| !matches!(node, Node::Item(item) if matches!(item.kind, ItemKind::Mod(..))))
        .all(|(_, node)| {
            node.generics().is_none_or(|generics| {
                !generics.params.iter().any(|parameter| matches!(parameter.kind, GenericParamKind::Type { .. }))
            }) && !matches!(node, Node::Block(block) if block.stmts.iter().any(|stmt| matches!(stmt.kind, StmtKind::Item(_))))
        })
}

#[test]
fn ui_eta() {
    dylint_testing::ui_test_example(env!("CARGO_PKG_NAME"), "eta");
}

#[test]
fn ui_ref_aware() {
    dylint_testing::ui_test_example(env!("CARGO_PKG_NAME"), "ref_aware");
}
