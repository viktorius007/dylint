#![feature(rustc_private)]
#![warn(unused_extern_crates)]

extern crate rustc_attr_ir;
extern crate rustc_errors;
extern crate rustc_hir;
extern crate rustc_lexer;
extern crate rustc_middle;
extern crate rustc_span;

use clippy_utils::{diagnostics::span_lint_and_then, is_test_function};
use daggy::{
    NodeIndex,
    petgraph::{
        algo::kosaraju_scc,
        graph::DiGraph,
        visit::{EdgeFiltered, EdgeRef},
    },
};
use rustc_attr_ir::find_attr;
use rustc_errors::Applicability;
use rustc_hir::{
    BodyId, Expr, ExprKind, ImplItemKind, ItemKind, Mod, Node,
    def::DefKind,
    def_id::{CRATE_MOD_ID, DefId, LocalDefId, LocalModId},
    intravisit::{self, Visitor},
};
use rustc_lexer::{DocStyle, FrontmatterAllowed, TokenKind, tokenize};
use rustc_lint::{LateContext, LateLintPass, LintContext};
use rustc_span::{
    BytePos, FileName, SourceFile, Span,
    hygiene::{ExpnData, ExpnId, ExpnKind, MacroKind},
};
use serde::Deserialize;
use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    ops::Range,
};

dylint_linting::impl_late_lint! {
    /// ### What it does
    ///
    /// It enforces a relative order among module-level functions and associated functions and
    /// methods in `impl` blocks. Callers must precede their module-local callees. Functions called
    /// by the same caller should appear in call order. When requirements form a cycle, the lint drops
    /// every requirement inside the cycle. Each `impl` block moves as one unit in its module, and methods
    /// can move within their own `impl` block. Functions that reach each other through calls can appear in
    /// any relative order. Calls through other modules count toward that group.
    ///
    /// ### Why is this bad?
    ///
    /// Without a certain order, it can be difficult to navigate through the module's functions.
    ///
    /// ### Example
    ///
    /// ```rust
    /// fn bar() {}
    ///
    /// fn foo() {
    ///     bar();
    /// }
    /// ```
    ///
    /// Use instead:
    ///
    /// ```rust
    /// fn foo() {
    ///     bar();
    /// }
    ///
    /// fn bar() {}
    /// ```
    ///
    /// ### Configuration
    ///
    /// - `check_test_functions: bool` (default `false`): Include functions marked with `#[test]` in
    ///   the ordering checks.
    /// - `impl_blocks_before_functions: bool` (default `false`): Drop every constraint that would
    ///   put a module-level function before an `impl` block. Set this when another rule already
    ///   places all `impl` blocks before all module-level functions, as Clippy's
    ///   `arbitrary_source_item_ordering` does with its default module item groupings. Without
    ///   it, a module-level function that calls a method of a type defined in the same module
    ///   cannot satisfy both rules.
    ///
    /// ### Known problems
    ///
    /// - While the lint may seem strict, its rules do not completely dictate the order of a
    ///   module's functions. Judgement must often be exercised to address the lint's warnings.
    /// - Calls through trait methods may not constrain the position of their concrete
    ///   implementation.
    pub NON_TOPOLOGICALLY_SORTED_FUNCTIONS,
    Warn,
    "Enforce callers before callees and compatible call ordering among module-local functions",
    NonTopologicallySortedFunctions::new()
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Config {
    check_test_functions: bool,
    impl_blocks_before_functions: bool,
}

struct NonTopologicallySortedFunctions {
    config: Config,
    calls: HashMap<LocalDefId, Vec<Callee>>,
    recursive_groups: HashMap<LocalDefId, usize>,
    fix_windows: Vec<Span>,
    shared_item_spans: HashSet<(BytePos, BytePos)>,
    shared_file_starts: HashMap<BytePos, BytePos>,
    source_conflicts: HashMap<(BytePos, BytePos), usize>,
    module_constraints: HashMap<LocalModId, ConstraintGraph>,
}

struct Callee {
    pub callee_local_def_id: LocalDefId,
    pub call_span: Span,
}

/// Explains why function `foo` must come before function `bar`.
#[derive(Clone, Copy)]
enum ConstraintReason {
    /// `foo` calls `bar` at the given span.
    CallerCallee { call_span: Span },
    /// `foo` and `bar` are both called by `caller`, with `foo` called first.
    CallOrder {
        caller: LocalDefId,
        first_call_span: Span,
        second_call_span: Span,
    },
}

struct Finder<'a, 'tcx> {
    cx: &'a LateContext<'tcx>,
    seen: HashSet<LocalDefId>,
    #[rustfmt::skip] // https://github.com/rust-lang/rustfmt/issues/6180
    /// Distinct callees in order of first occurrence during a preorder traversal of the body.
    ///
    /// Each element stores:
    ///
    /// - The `LocalDefId` of the callee
    /// - The `Span` of the call site
    ///
    /// This order determines proposed constraints between callees. For example, calls to `bar()`
    /// followed by `baz()` propose that `bar` be defined before `baz`. A cycle may cause the
    /// constraint to be rejected.
    ///
    /// The `Span` is later used to produce more precise diagnostics; if a function is out of order,
    /// we can point to the exact call site that implies the constraint.
    order: Vec<Callee>,
}

impl<'tcx> Visitor<'tcx> for Finder<'_, 'tcx> {
    type NestedFilter = rustc_middle::hir::nested_filter::OnlyBodies;

    fn maybe_tcx(&mut self) -> Self::MaybeTyCtxt {
        self.cx.tcx
    }

    fn visit_expr(&mut self, ex: &'tcx Expr<'tcx>) {
        let callee_def_id = match ex.kind {
            ExprKind::Call(callee, _) => {
                if let ExprKind::Path(ref qpath) = callee.kind {
                    self.cx.qpath_res(qpath, callee.hir_id).opt_def_id()
                } else {
                    None
                }
            }
            ExprKind::MethodCall(..) => self
                .cx
                .tcx
                .typeck(ex.hir_id.owner.def_id)
                .type_dependent_def_id(ex.hir_id),
            _ => None,
        };

        if let Some(local_def_id) = callee_def_id.and_then(DefId::as_local)
            && self.seen.insert(local_def_id)
        {
            self.order.push(Callee {
                callee_local_def_id: local_def_id,
                call_span: ex.span,
            });
        }

        intravisit::walk_expr(self, ex);
    }
}

impl<'tcx> LateLintPass<'tcx> for NonTopologicallySortedFunctions {
    fn check_crate(&mut self, cx: &LateContext<'tcx>) {
        self.calls = cx
            .tcx
            .hir_body_owners()
            .filter(|&id| matches!(cx.tcx.def_kind(id), DefKind::Fn | DefKind::AssocFn))
            .filter_map(|id| {
                let body = cx.tcx.hir_maybe_body_owned_by(id)?;
                Some((id, Self::collect_callees_in_body(cx, body.id())))
            })
            .collect();
        self.recursive_groups = Self::find_recursive_groups(&self.calls);
        // A file can supply items to two modules, for example via #[path].
        // Different spellings or hard links may give the same file separate source-map entries.
        let source_map = cx.sess().source_map();
        let mut files_by_hash = HashMap::new();
        for file in source_map.files().iter().filter(|file| !file.is_imported()) {
            let range = (file.start_pos, file.end_position());
            if let Some(other) = files_by_hash.insert(file.src_hash, range) {
                self.shared_item_spans.extend([other, range]);
            }
        }
        // A derive can give several generated impls the same span. Only repeated written
        // spans indicate that the compiler loaded the same item into multiple modules.
        let mut seen = HashSet::new();
        for id in cx.tcx.hir_crate_items(()).free_items() {
            let item = cx.tcx.hir_item(id);
            if !item.span.from_expansion()
                && matches!(item.kind, ItemKind::Fn { .. } | ItemKind::Impl(..))
            {
                let range = (item.span.lo(), item.span.hi());
                if !seen.insert(range) {
                    self.shared_item_spans.insert(range);
                }
            }
        }

        // Normalize aliases of a shared source file without merging independent files
        // that happen to contain identical text.
        let mut canonical_starts = HashMap::new();
        for file in source_map.files().iter() {
            if !self
                .shared_item_spans
                .contains(&(file.start_pos, file.end_position()))
            {
                continue;
            }
            if let FileName::Real(name) = &file.name
                && let Some(path) = name.local_path().and_then(|path| path.canonicalize().ok())
            {
                let original = *canonical_starts.entry(path).or_insert(file.start_pos);
                self.shared_file_starts.insert(file.start_pos, original);
            }
        }

        let modules = cx.tcx.hir_crate_items(()).free_items().filter_map(|id| {
            let item = cx.tcx.hir_item(id);
            matches!(item.kind, ItemKind::Mod(..))
                .then_some(LocalModId::new_unchecked(item.owner_id.def_id))
        });
        self.module_constraints = std::iter::once(CRATE_MOD_ID)
            .chain(modules)
            .map(|id| {
                let (module, _) = cx.tcx.hir_get_module(id);
                (id, self.collect_module_constraints(cx, module))
            })
            .collect();
        self.source_conflicts = self.find_source_conflicts(cx);
    }

    fn check_mod(
        &mut self,
        cx: &LateContext<'tcx>,
        _module: &'tcx Mod<'tcx>,
        module_id: LocalModId,
    ) {
        let Some(constraints) = self.module_constraints.remove(&module_id) else {
            return;
        };
        let violations = self.find_violations(cx, &constraints);

        let level = cx.get_lint_level_spec(NON_TOPOLOGICALLY_SORTED_FUNCTIONS);
        let edits: Vec<_> = violations
            .iter()
            .map(|violation| {
                // A macro may preserve the root hygiene of an item supplied as an
                // argument. Its span is still inside the invocation's delimiters.
                if [
                    (violation.id_first_item, violation.span_first_item),
                    (violation.id_second_item, violation.span_second_item),
                ]
                .into_iter()
                .any(|(id, span)| {
                    !span.from_expansion()
                        && matches!(
                            cx.tcx.expn_that_defined(id.to_def_id()).expn_data().kind,
                            ExpnKind::Macro(MacroKind::Bang, _)
                        )
                }) {
                    return None;
                }
                self.move_item(
                    cx,
                    violation.span_second_item,
                    violation.span_first_item,
                    &constraints.macro_definitions,
                )
            })
            .collect();
        let mut candidates: Vec<_> = edits
            .iter()
            .enumerate()
            .filter(|_| !level.is_allow() && !level.is_expect())
            .filter_map(|(index, edit)| {
                let (removal, insertion, text) = edit.as_ref()?;
                Some((index, *removal, *insertion, text))
            })
            .collect();
        // An outer move can carry a method along with its impl, so prefer the latest
        // destination. For a shared destination, insert disjoint items in source order.
        candidates.sort_by_key(|&(_, removal, insertion, _)| {
            (std::cmp::Reverse(insertion.lo()), removal.lo())
        });
        let mut deferred = HashSet::new();
        let mut suggestions = HashMap::new();
        for group in candidates.chunk_by(|a, b| a.2.lo() == b.2.lo()) {
            let (first_index, first_removal, insertion, _) = group[0];
            let window = first_removal.with_hi(insertion.lo());
            deferred.extend(group.iter().map(|&(index, ..)| index));
            if self
                .fix_windows
                .iter()
                .any(|other| window.lo() <= other.hi() && other.lo() <= window.hi())
            {
                continue;
            }
            self.fix_windows.push(window);
            deferred.remove(&first_index);
            let mut removals: Vec<(Span, String)> = Vec::new();
            let mut moved = String::new();
            for &(_, removal, _, text) in group {
                if let Some((last, _)) = removals.last_mut() {
                    if removal.lo() < last.hi() {
                        continue;
                    }
                    if removal.lo() == last.hi() {
                        *last = last.with_hi(removal.hi());
                    } else {
                        removals.push((removal, String::new()));
                    }
                } else {
                    removals.push((removal, String::new()));
                }
                moved.push_str(text);
            }
            removals.push((insertion, moved));
            suggestions.insert(first_index, removals);
        }

        for (index, (violation, edit)) in violations.into_iter().zip(edits).enumerate() {
            if !deferred.contains(&index) {
                let suggestion = suggestions.remove(&index).or_else(|| {
                    let (removal, insertion, text) = edit?;
                    Some(vec![(removal, String::new()), (insertion, text)])
                });
                Self::report_violation(cx, violation, suggestion);
            }
        }
    }
}

impl NonTopologicallySortedFunctions {
    fn new() -> Self {
        Self {
            config: dylint_linting::config_or_default(env!("CARGO_PKG_NAME")),
            calls: HashMap::new(),
            recursive_groups: HashMap::new(),
            fix_windows: Vec::new(),
            shared_item_spans: HashSet::new(),
            shared_file_starts: HashMap::new(),
            source_conflicts: HashMap::new(),
            module_constraints: HashMap::new(),
        }
    }

    fn find_recursive_groups(
        calls: &HashMap<LocalDefId, Vec<Callee>>,
    ) -> HashMap<LocalDefId, usize> {
        let mut graph = DiGraph::new();
        let indices: HashMap<_, _> = calls.keys().map(|&id| (id, graph.add_node(id))).collect();
        for (caller, callees) in calls {
            for callee in callees {
                if let Some(&target) = indices.get(&callee.callee_local_def_id) {
                    graph.add_edge(indices[caller], target, ());
                }
            }
        }

        Self::cyclic_members(kosaraju_scc(&graph))
            .into_iter()
            .map(|(node, group)| (graph[node], group))
            .collect()
    }

    fn collect_callees_in_body(cx: &LateContext<'_>, body_id: BodyId) -> Vec<Callee> {
        let body = cx.tcx.hir_body(body_id);
        let mut finder = Finder {
            cx,
            seen: HashSet::new(),
            order: Vec::new(),
        };
        intravisit::walk_body(&mut finder, body);
        finder.order
    }

    /// Build caller-callee constraints: each caller must come before its callees.
    fn build_caller_callee_constraint(
        &self,
        caller_id: LocalDefId,
        callees: &[Callee],
        constraints: &mut ConstraintGraph,
    ) {
        for &Callee {
            callee_local_def_id,
            call_span,
        } in callees
        {
            constraints.add(
                caller_id,
                callee_local_def_id,
                ConstraintReason::CallerCallee { call_span },
                &self.recursive_groups,
            );
        }
    }

    /// Build call-order constraints: if a caller calls `foo` before `bar`, then `foo` must be
    /// defined before `bar`.
    fn build_call_order_constraints(
        &self,
        caller_id: LocalDefId,
        callees: &[Callee],
        constraints: &mut ConstraintGraph,
    ) {
        for i in 0..callees.len() {
            for j in (i + 1)..callees.len() {
                let a = callees[i].callee_local_def_id;
                let b = callees[j].callee_local_def_id;
                constraints.add(
                    a,
                    b,
                    ConstraintReason::CallOrder {
                        caller: caller_id,
                        first_call_span: callees[i].call_span,
                        second_call_span: callees[j].call_span,
                    },
                    &self.recursive_groups,
                );
            }
        }
    }

    fn collect_module_constraints(
        &self,
        cx: &LateContext<'_>,
        module: &Mod<'_>,
    ) -> ConstraintGraph {
        // Collect module-level functions and associated functions and methods from `impl` blocks
        // in source order.
        let mut macro_definitions = Vec::new();
        let mut def_order: Vec<LocalDefId> = vec![];
        let mut functions: HashMap<LocalDefId, Span> = HashMap::new();
        let mut unit_spans: HashMap<LocalDefId, Span> = HashMap::new();
        let mut function_unit_map: HashMap<LocalDefId, LocalDefId> = HashMap::new();
        let mut add_function = |local_def_id, span, unit, unit_span| {
            if self.config.check_test_functions || !is_test_function(cx.tcx, local_def_id) {
                def_order.push(local_def_id);
                functions.insert(local_def_id, span);
                function_unit_map.insert(local_def_id, unit);
                unit_spans.insert(unit, unit_span);
            }
        };

        for item_id in module.item_ids {
            let item = cx.tcx.hir_item(*item_id);
            if find_attr!(cx.tcx, item.hir_id(), MacroUse { .. })
                || matches!(item.kind, ItemKind::Macro(_, definition, _) if definition.macro_rules)
            {
                macro_definitions.push(Self::written_callsite(item.span));
            }
            match item.kind {
                ItemKind::Fn { .. } => add_function(
                    item.owner_id.def_id,
                    item.span,
                    item.owner_id.def_id,
                    item.span,
                ),
                ItemKind::Impl(impl_) => {
                    for impl_item_id in impl_.items {
                        let impl_item = cx.tcx.hir_impl_item(*impl_item_id);
                        if let ImplItemKind::Fn(..) = impl_item.kind {
                            add_function(
                                impl_item.owner_id.def_id,
                                impl_item.span,
                                item.owner_id.def_id,
                                item.span,
                            );
                        }
                    }
                }
                _ => {}
            }
        }

        let mut constraints =
            ConstraintGraph::new(function_unit_map, self.config.impl_blocks_before_functions);
        let calls = def_order
            .into_iter()
            .filter_map(|id| self.calls.get(&id).map(|callees| (id, callees)));
        for (caller_id, callees) in calls.clone() {
            self.build_caller_callee_constraint(caller_id, callees, &mut constraints);
        }

        for (caller_id, callees) in calls {
            self.build_call_order_constraints(caller_id, callees, &mut constraints);
        }

        constraints.functions = functions;
        constraints.unit_spans = unit_spans;
        constraints.macro_definitions = macro_definitions;
        constraints
    }

    fn source_range(&self, cx: &LateContext<'_>, span: Span) -> (BytePos, BytePos) {
        let site = Self::written_callsite(span);
        let file = cx.sess().source_map().lookup_source_file(site.lo());
        if let Some(&start) = self.shared_file_starts.get(&file.start_pos) {
            (
                start + (site.lo() - file.start_pos),
                start + (site.hi() - file.start_pos),
            )
        } else {
            (site.lo(), site.hi())
        }
    }

    fn find_source_conflicts(&self, cx: &LateContext<'_>) -> HashMap<(BytePos, BytePos), usize> {
        // Multiple definitions can use one written invocation, and modules can
        // share written items. A cycle over those positions has no written order.
        let mut graph = DiGraph::<_, ()>::new();
        let mut nodes = HashMap::new();
        for constraints in self.module_constraints.values() {
            for (a, b, _) in constraints.order_edges() {
                let (first, second) = constraints.item_spans(a, b);
                let first = self.source_range(cx, first);
                let second = self.source_range(cx, second);
                if first != second {
                    let from = *nodes.entry(first).or_insert_with(|| graph.add_node(first));
                    let to = *nodes
                        .entry(second)
                        .or_insert_with(|| graph.add_node(second));
                    graph.update_edge(from, to, ());
                }
            }
        }
        Self::cyclic_members(kosaraju_scc(&graph))
            .into_iter()
            .map(|(node, group)| (graph[node], group))
            .collect()
    }

    fn find_violations(
        &self,
        cx: &LateContext<'_>,
        constraints: &ConstraintGraph,
    ) -> Vec<Violation> {
        let mut violations: Vec<Violation> = constraints
            .order_edges()
            .filter_map(|(a, b, reason)| {
                let unit_b = constraints.unit_of(b);
                let within_unit = constraints.unit_of(a) == unit_b;
                let (span_a, span_b) = constraints.item_spans(a, b);
                let source_a = self.source_range(cx, span_a);
                let source_b = self.source_range(cx, span_b);
                if self
                    .source_conflicts
                    .get(&source_a)
                    .is_some_and(|group| self.source_conflicts.get(&source_b) == Some(group))
                {
                    return None;
                }
                // Expanded definitions can have spans in the macro's source file. Compare their
                // invocation locations, while retaining the original spans for diagnostics.
                if Self::written_callsite(span_a).lo() >= Self::written_callsite(span_b).hi() {
                    let name_a = cx.tcx.def_path_str(a.to_def_id());
                    let name_b = cx.tcx.def_path_str(b.to_def_id());
                    let (id_first_item, id_second_item) = if within_unit {
                        (a, b)
                    } else {
                        (constraints.unit_of(a), unit_b)
                    };
                    let move_kind = if unit_b == b {
                        MoveKind::FunctionInModule
                    } else if within_unit {
                        MoveKind::FunctionWithinImpl
                    } else {
                        MoveKind::ImplBlock
                    };
                    let violation = Violation {
                        span_first_item: span_a,
                        span_second_item: span_b,
                        id_first_item,
                        id_second_item,
                        path_second_item: cx.tcx.def_path_str(id_second_item.to_def_id()),
                        name_first_fn: name_a,
                        name_second_fn: name_b,
                        move_kind,
                        reason,
                    };
                    Some(violation)
                } else {
                    None
                }
            })
            .collect();

        // Sort by the function or `impl` block that must move, then by its required
        // predecessors in reverse source order.
        violations.sort_by(Self::compare_violations);

        // Multiple constraints can target one method or `impl` block. Keep the constraint
        // whose required predecessor appears latest in source order.
        violations.dedup_by_key(|violation| violation.id_second_item);

        violations
    }

    fn cyclic_members(groups: Vec<Vec<NodeIndex>>) -> HashMap<NodeIndex, usize> {
        groups
            .into_iter()
            .enumerate()
            .filter(|(_, members)| members.len() > 1)
            .flat_map(|(group, members)| members.into_iter().map(move |node| (node, group)))
            .collect()
    }

    fn compare_violations(a: &Violation, b: &Violation) -> Ordering {
        a.span_second_item
            .source_callsite()
            .lo()
            .cmp(&b.span_second_item.source_callsite().lo())
            // Cross-unit constraints on different functions in one `impl` block can require moving
            // that block. Macro invocations can share spans too, so group by the function or `impl`
            // block that must move before comparing predecessors.
            .then(a.path_second_item.cmp(&b.path_second_item))
            // For each group, sort required predecessors in reverse source order.
            .then(
                Self::written_callsite(b.span_first_item)
                    .lo()
                    .cmp(&Self::written_callsite(a.span_first_item).lo()),
            )
            .then(a.name_first_fn.cmp(&b.name_first_fn))
    }

    fn outer_expansion(span: Span) -> ExpnData {
        // A nested invocation can retain a root-context call site when it is
        // supplied as a macro argument. Follow the expansion ancestry too.
        let mut expansion = span.ctxt().outer_expn_data();
        loop {
            if expansion.parent != ExpnId::root() {
                expansion = expansion.parent.expn_data();
            } else if expansion.call_site.from_expansion() {
                expansion = expansion.call_site.ctxt().outer_expn_data();
            } else {
                return expansion;
            }
        }
    }

    fn written_callsite(span: Span) -> Span {
        if span.from_expansion() {
            Self::outer_expansion(span).call_site
        } else {
            span
        }
    }

    fn written_item(cx: &LateContext<'_>, span: Span, moving: bool) -> Option<Span> {
        if !span.from_expansion() {
            return Some(span);
        }

        let expansion = Self::outer_expansion(span);
        if !matches!(expansion.kind, ExpnKind::Macro(MacroKind::Bang, _)) {
            return None;
        }
        if moving {
            // Moving the invocation can change what it expands to. Limit
            // moves to local declarative macros whose bindings we can check.
            let Node::Item(definition) = cx.tcx.hir_get_if_local(expansion.macro_def_id?)? else {
                return None;
            };
            if !matches!(definition.kind, ItemKind::Macro(..))
                || find_attr!(cx.tcx, definition.hir_id(), RustcBuiltinMacro { .. })
            {
                return None;
            }
        }
        Some(expansion.call_site)
    }

    fn move_item(
        &self,
        cx: &LateContext<'_>,
        item: Span,
        after: Span,
        macro_definitions: &[Span],
    ) -> Option<(Span, Span, String)> {
        let moves_macro = item.from_expansion();
        let follows_macro = after.from_expansion();
        let item = Self::written_item(cx, item, true)?;
        let after = Self::written_item(cx, after, false)?;
        if item.ctxt() != after.ctxt()
            || self
                .shared_item_spans
                .iter()
                .any(|&(lo, hi)| lo < after.hi() && item.lo() < hi)
        {
            return None;
        }
        let source_map = cx.sess().source_map();
        let file = source_map.lookup_source_file(item.lo());
        if file.is_imported() || !file.contains(after.hi()) {
            return None;
        }
        let source = file.src.as_ref()?;
        let offset = |pos: BytePos| (pos - file.start_pos).0 as usize;
        let lo = Self::leading_trivia(source, offset(item.lo()))?;
        let start = Self::line_start(source, lo).unwrap_or(lo);
        let item_end = Self::item_end(source, offset(item.hi()), moves_macro)?;
        let end = Self::line_end(source, item_end)?;
        let anchor_end = Self::item_end(source, offset(after.hi()), follows_macro)?;
        let destination = Self::line_end(source, anchor_end)?;
        if end > offset(after.lo())
            || end >= destination
            || macro_definitions
                .iter()
                .any(|definition| item.lo() < definition.hi() && definition.lo() < after.hi())
            || Self::has_textual_macro_binding(&source[start..destination])
        {
            return None;
        }

        // Carry a separating blank line when there is one. A compact item ends at
        // its last token or comment. Remove its horizontal separator from the old site.
        let whole_line = source[..end].ends_with('\n');
        let removal_end = if whole_line {
            end + usize::from(source[end..].starts_with('\n'))
        } else {
            end + source[end..]
                .bytes()
                .take_while(|byte| matches!(byte, b' ' | b'\t'))
                .count()
        };
        let mut text = if whole_line {
            Self::original_text(&file, source, end..removal_end)
        } else {
            String::new()
        };
        let moved = Self::original_text(&file, source, start..end);
        if source[..destination].ends_with('\n') {
            let line_ending = Self::original_text(&file, source, destination - 1..destination);
            if !whole_line {
                let predecessor = offset(after.lo());
                if let Some(line_start) = Self::line_start(source, predecessor) {
                    text.push_str(&source[line_start..predecessor]);
                }
            }
            text.push_str(&moved);
            if !whole_line {
                text.push_str(&line_ending);
            }
        } else if let Some(item_text) = moved.strip_suffix('\n') {
            let item_text = item_text.strip_suffix('\r').unwrap_or(item_text);
            let line_ending = &moved[item_text.len()..];
            text.push_str(line_ending);
            text.push_str(item_text);
            if destination < source.len() {
                text.push_str(line_ending);
            }
        } else {
            text.push(' ');
            text.push_str(&moved);
        }

        let pos = |index| file.start_pos + BytePos(index);
        let removal = item
            .with_lo(pos(u32::try_from(start).ok()?))
            .with_hi(pos(u32::try_from(removal_end).ok()?));
        let insertion = after
            .with_hi(pos(u32::try_from(destination).ok()?))
            .shrink_to_hi();
        Some((removal, insertion, text))
    }

    fn original_text(file: &SourceFile, source: &str, range: Range<usize>) -> String {
        // rustc's source map strips a BOM and normalizes CRLF to LF. Diagnostic byte
        // ranges use the original offsets, so restore each CR in the replacement.
        let mut text = source[range.clone()].to_owned();
        let changes = &file.normalized_pos;
        let start = changes.partition_point(|pos| pos.pos.0 as usize <= range.start);
        let end = changes.partition_point(|pos| pos.pos.0 as usize <= range.end);
        for change in changes[start..end].iter().rev() {
            text.insert(change.pos.0 as usize - 1 - range.start, '\r');
        }
        text
    }

    fn item_end(source: &str, mut end: usize, is_macro: bool) -> Option<usize> {
        if is_macro {
            // A call site excludes any terminating semicolon and its leading trivia.
            let mut trivia = 0;
            for token in tokenize(source.get(end..)?, FrontmatterAllowed::No) {
                match token.kind {
                    TokenKind::Whitespace
                    | TokenKind::LineComment { doc_style: None }
                    | TokenKind::BlockComment {
                        doc_style: None, ..
                    } => {
                        trivia += token.len as usize;
                    }
                    TokenKind::Semi => {
                        end += trivia + token.len as usize;
                        break;
                    }
                    _ => break,
                }
            }
        }
        Some(end)
    }

    fn tokens(source: &str) -> Vec<(TokenKind, Range<usize>)> {
        let mut offset = 0;
        tokenize(source, FrontmatterAllowed::No)
            .filter_map(|token| {
                let start = offset;
                offset += token.len as usize;
                (token.kind != TokenKind::Whitespace).then_some((token.kind, start..offset))
            })
            .collect()
    }

    fn leading_trivia(source: &str, mut start: usize) -> Option<usize> {
        let tokens = Self::tokens(source.get(..start)?);
        let mut tokens = tokens.iter().rev();
        while let Some((kind, range)) = tokens.next() {
            match kind {
                TokenKind::LineComment {
                    doc_style: Some(DocStyle::Outer),
                }
                | TokenKind::BlockComment {
                    doc_style: Some(DocStyle::Outer),
                    ..
                } => {
                    start = range.start;
                }
                TokenKind::LineComment { doc_style: None }
                | TokenKind::BlockComment {
                    doc_style: None, ..
                } if Self::line_start(source, range.start).is_some()
                    && source[range.end..start]
                        .bytes()
                        .filter(|&byte| byte == b'\n')
                        .count()
                        <= 1 =>
                {
                    start = range.start;
                }
                TokenKind::LineComment { doc_style: None }
                | TokenKind::BlockComment {
                    doc_style: None, ..
                } => {}
                TokenKind::CloseBracket => {
                    let mut depth = 1;
                    for (kind, _) in tokens.by_ref() {
                        match kind {
                            TokenKind::CloseBracket => depth += 1,
                            TokenKind::OpenBracket => depth -= 1,
                            _ => {}
                        }
                        if depth == 0 {
                            break;
                        }
                    }
                    if let Some((TokenKind::Pound, pound)) = tokens.find(|(kind, _)| {
                        !matches!(
                            kind,
                            TokenKind::LineComment { .. } | TokenKind::BlockComment { .. }
                        )
                    }) {
                        start = pound.start;
                    } else {
                        break;
                    }
                }
                _ => break,
            }
        }
        Some(start)
    }

    fn line_start(source: &str, pos: usize) -> Option<usize> {
        let before = source.get(..pos)?;
        let start = before.rfind('\n').map_or(0, |index| index + 1);
        before[start..].trim().is_empty().then_some(start)
    }

    fn line_end(source: &str, pos: usize) -> Option<usize> {
        let after = source.get(pos..)?;
        let mut consumed = 0;
        let mut trailing_end = pos;
        for token in tokenize(after, FrontmatterAllowed::No) {
            let next = consumed + token.len as usize;
            match token.kind {
                TokenKind::Whitespace => {
                    if let Some(newline) = after[consumed..next].find('\n') {
                        return Some(pos + consumed + newline + 1);
                    }
                }
                TokenKind::LineComment { doc_style: None }
                | TokenKind::BlockComment {
                    doc_style: None,
                    terminated: true,
                } => trailing_end = pos + next,
                _ => return Some(trailing_end),
            }
            consumed = next;
        }
        Some(trailing_end)
    }

    fn has_textual_macro_binding(source: &str) -> bool {
        // The HIR exposes macro definitions produced by active expansions. Also check
        // written declarations and imports, including ones disabled by cfg.
        let mut depth = 0;
        let mut attribute = false;
        let mut previous = None;
        for (kind, range) in Self::tokens(source) {
            let token = &source[range];
            match kind {
                TokenKind::LineComment { .. } | TokenKind::BlockComment { .. } => continue,
                TokenKind::Pound if depth == 0 => attribute = true,
                TokenKind::OpenParen | TokenKind::OpenBracket | TokenKind::OpenBrace => {
                    depth += 1;
                }
                TokenKind::CloseParen | TokenKind::CloseBracket | TokenKind::CloseBrace => {
                    depth -= 1;
                    if depth == 0 {
                        attribute = false;
                    }
                }
                TokenKind::Ident if attribute && token == "macro_use" => return true,
                TokenKind::Bang if depth == 0 && previous == Some("macro_rules") => return true,
                _ => {}
            }
            previous = Some(token);
        }
        false
    }

    fn report_violation(
        cx: &LateContext<'_>,
        violation: Violation,
        edit: Option<Vec<(Span, String)>>,
    ) {
        let Violation {
            name_first_fn,
            name_second_fn,
            span_second_item,
            move_kind,
            reason,
            ..
        } = violation;
        span_lint_and_then(
            cx,
            NON_TOPOLOGICALLY_SORTED_FUNCTIONS,
            span_second_item,
            "function definitions are not topologically sorted",
            |diag| {
                diag.span_label(
                    span_second_item,
                    format!(
                        "function `{name_second_fn}` should be defined after `{name_first_fn}`"
                    ),
                );

                diag.help(match move_kind {
                    MoveKind::FunctionInModule => {
                        format!("move {name_second_fn}'s definition to later in the module")
                    }
                    MoveKind::FunctionWithinImpl => {
                        format!("move {name_second_fn}'s definition to later in the impl block")
                    }
                    MoveKind::ImplBlock => format!(
                        "move the impl block containing `{name_second_fn}` to later in the module"
                    ),
                });

                if let Some(edits) = edit {
                    diag.multipart_suggestion(
                        "move the item after its predecessor",
                        edits,
                        Applicability::MachineApplicable,
                    );
                } else {
                    diag.help("move this item by hand");
                }

                match reason {
                    ConstraintReason::CallerCallee { call_span } => {
                        diag.span_note(
                            call_span,
                            format!("`{name_second_fn}` is called from `{name_first_fn}` here"),
                        );
                    }
                    ConstraintReason::CallOrder {
                        caller,
                        first_call_span,
                        second_call_span,
                    } => {
                        let caller_name = cx.tcx.def_path_str(caller.to_def_id());
                        diag.span_note(
                            first_call_span,
                            format!("`{caller_name}` calls `{name_first_fn}` here"),
                        );
                        diag.span_note(
                            second_call_span,
                            format!("`{caller_name}` calls `{name_second_fn}` here"),
                        );
                    }
                }
            },
        );
    }
}

struct ConstraintGraph {
    functions: HashMap<LocalDefId, Span>,
    unit_spans: HashMap<LocalDefId, Span>,
    macro_definitions: Vec<Span>,
    function_graph: DiGraph<LocalDefId, ConstraintReason>,
    function_node_indices: HashMap<LocalDefId, NodeIndex>,
    // Each free function and each impl block moves as one unit.
    unit_graph: DiGraph<LocalDefId, ()>,
    unit_node_indices: HashMap<LocalDefId, NodeIndex>,
    function_unit_map: HashMap<LocalDefId, LocalDefId>,
    impl_blocks_before_functions: bool,
}

impl ConstraintGraph {
    fn new(
        function_unit_map: HashMap<LocalDefId, LocalDefId>,
        impl_blocks_before_functions: bool,
    ) -> Self {
        Self {
            functions: HashMap::new(),
            unit_spans: HashMap::new(),
            macro_definitions: Vec::new(),
            function_graph: DiGraph::new(),
            function_node_indices: HashMap::new(),
            unit_graph: DiGraph::new(),
            unit_node_indices: HashMap::new(),
            function_unit_map,
            impl_blocks_before_functions,
        }
    }

    fn add(
        &mut self,
        before: LocalDefId,
        after: LocalDefId,
        reason: ConstraintReason,
        recursive_groups: &HashMap<LocalDefId, usize>,
    ) {
        if before == after
            || !self.function_unit_map.contains_key(&before)
            || !self.function_unit_map.contains_key(&after)
            || recursive_groups
                .get(&before)
                .is_some_and(|group| recursive_groups.get(&after) == Some(group))
            || (self.impl_blocks_before_functions
                && !self.is_in_impl_block(before)
                && self.is_in_impl_block(after))
        {
            return;
        }

        let from = *self
            .function_node_indices
            .entry(before)
            .or_insert_with(|| self.function_graph.add_node(before));
        let to = *self
            .function_node_indices
            .entry(after)
            .or_insert_with(|| self.function_graph.add_node(after));

        // Keep the direct call as the diagnostic reason when both rules propose this edge.
        if self.function_graph.find_edge(from, to).is_none() {
            self.function_graph.add_edge(from, to, reason);
        }

        let before_unit = self.unit_of(before);
        let after_unit = self.unit_of(after);
        if before_unit != after_unit {
            let from = *self
                .unit_node_indices
                .entry(before_unit)
                .or_insert_with(|| self.unit_graph.add_node(before_unit));
            let to = *self
                .unit_node_indices
                .entry(after_unit)
                .or_insert_with(|| self.unit_graph.add_node(after_unit));
            self.unit_graph.update_edge(from, to, ());
        }
    }

    fn order_edges(&self) -> impl Iterator<Item = (LocalDefId, LocalDefId, ConstraintReason)> + '_ {
        let units_in_conflict =
            NonTopologicallySortedFunctions::cyclic_members(kosaraju_scc(&self.unit_graph));
        let internal_edges = EdgeFiltered::from_fn(&self.function_graph, |edge| {
            self.unit_of(self.function_graph[edge.source()])
                == self.unit_of(self.function_graph[edge.target()])
        });
        let functions_in_conflict =
            NonTopologicallySortedFunctions::cyclic_members(kosaraju_scc(&internal_edges));

        self.function_graph
            .raw_edges()
            .iter()
            .filter_map(move |edge| {
                let a = self.function_graph[edge.source()];
                let b = self.function_graph[edge.target()];
                let unit_a = self.unit_of(a);
                let unit_b = self.unit_of(b);
                let (groups, from, to) = if unit_a == unit_b {
                    (&functions_in_conflict, edge.source(), edge.target())
                } else {
                    (
                        &units_in_conflict,
                        self.unit_node_indices[&unit_a],
                        self.unit_node_indices[&unit_b],
                    )
                };
                (!groups
                    .get(&from)
                    .is_some_and(|group| groups.get(&to) == Some(group)))
                .then_some((a, b, edge.weight))
            })
    }

    fn item_spans(&self, a: LocalDefId, b: LocalDefId) -> (Span, Span) {
        let (unit_a, unit_b) = (self.unit_of(a), self.unit_of(b));
        if unit_a == unit_b {
            (self.functions[&a], self.functions[&b])
        } else {
            (self.unit_spans[&unit_a], self.unit_spans[&unit_b])
        }
    }

    fn is_in_impl_block(&self, function: LocalDefId) -> bool {
        self.unit_of(function) != function
    }

    fn unit_of(&self, function: LocalDefId) -> LocalDefId {
        self.function_unit_map[&function]
    }
}

enum MoveKind {
    FunctionInModule,
    FunctionWithinImpl,
    ImplBlock,
}

struct Violation {
    name_first_fn: String,
    name_second_fn: String,
    id_first_item: LocalDefId,
    id_second_item: LocalDefId,
    path_second_item: String,
    span_first_item: Span,
    span_second_item: Span,
    move_kind: MoveKind,
    reason: ConstraintReason,
}

#[test]
fn ui() {
    dylint_testing::ui_test(env!("CARGO_PKG_NAME"), "ui");
}

// False negative: `bar` has an attribute macro and appears before its caller, `foo`.
#[test]
fn ui_attr() {
    dylint_testing::ui_test_example(env!("CARGO_PKG_NAME"), "ui_attr");
}

#[test]
fn ui_ignore_test_functions() {
    dylint_testing::ui::Test::src_base(env!("CARGO_PKG_NAME"), "ui_ignore_test_functions")
        .rustc_flags(["--test"])
        .run();
}

#[test]
fn ui_check_test_functions() {
    dylint_testing::ui::Test::src_base(env!("CARGO_PKG_NAME"), "ui_check_test_functions")
        .rustc_flags(["--test"])
        .dylint_toml("non_topologically_sorted_functions.check_test_functions = true")
        .run();
}

#[test]
fn ui_impl_blocks_before_functions() {
    dylint_testing::ui::Test::src_base(env!("CARGO_PKG_NAME"), "ui_impl_blocks_before_functions")
        .dylint_toml("non_topologically_sorted_functions.impl_blocks_before_functions = true")
        .run();
}

#[test]
fn ui_main_rs_are_equal() {
    let ui_ignore_test_functions_main_rs =
        std::fs::read_to_string("ui_ignore_test_functions/main.rs").unwrap();

    let ui_check_test_functions_main_rs =
        std::fs::read_to_string("ui_check_test_functions/main.rs").unwrap();

    assert_eq!(
        ui_ignore_test_functions_main_rs,
        ui_check_test_functions_main_rs
    );
}

#[test]
fn rustfix_reaches_a_stable_order_over_multiple_passes() {
    for (result, next_source) in [
        (
            include_str!("../ui_fix/overlap.fixed"),
            include_str!("../ui_fix/second_pass.rs"),
        ),
        (
            include_str!("../ui_fix/second_pass.fixed"),
            include_str!("../ui_fix/clean.rs"),
        ),
        (
            include_str!("../ui_fix/beside_group.fixed"),
            include_str!("../ui_fix/beside_group_second.rs"),
        ),
        (
            include_str!("../ui_fix/beside_group_second.fixed"),
            include_str!("../ui_fix/beside_group_clean.rs"),
        ),
        (
            include_str!("../ui_fix/bridge_first.fixed"),
            include_str!("../ui_fix/bridge_second.rs"),
        ),
        (
            include_str!("../ui_fix/bridge_second.fixed"),
            include_str!("../ui_fix/bridge_clean.rs"),
        ),
        (
            include_str!("../ui_fix/macro_scope.fixed"),
            include_str!("../ui_fix/macro_scope.rs"),
        ),
    ] {
        assert_eq!(result.as_bytes(), next_source.as_bytes());
    }

    dylint_testing::ui::Test::src_base(env!("CARGO_PKG_NAME"), "ui_fix")
        .rustc_flags(["--edition=2024"])
        .run();
}

#[test]
fn restores_original_newlines_in_suggestions() {
    rustc_span::create_default_session_globals_then(|| {
        let file = SourceFile::new(
            rustc_span::FileName::Custom("mixed line endings".to_owned()),
            "\u{feff}α\r\nβ\r\n\n".to_owned(),
            rustc_span::SourceFileHashAlgorithm::Sha256,
            None,
        )
        .unwrap();
        let source = file.src.as_ref().unwrap();
        assert_eq!(
            NonTopologicallySortedFunctions::original_text(&file, source, 0..3),
            "α\r\n"
        );
        assert_eq!(
            NonTopologicallySortedFunctions::original_text(&file, source, 3..7),
            "β\r\n\n"
        );
    });
}
