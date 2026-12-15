//! The collect pass: what this session declares, what it uses, and what constrains each
//! declaration's visibility.

use crate::facts::{
    self, CrateFacts, Decl, DocLink, Edge, EdgeKind, Graph, Kind, Manifest, ModPath, Names, Node,
    UseFact,
};
use rustc_ast::attr::AttributeExt;
use rustc_attr_ir::{find_attr, lint::LintCheckKind};
use rustc_hir::{
    AnonConst, Arm, BodyId, ConstBlock, Expr, ExprKind, FieldDef, HirId, ItemKind, Node as HirNode,
    OwnerNode, Pat, PatExpr, PatExprKind, PatKind, Path, QPath, StructTailExpr, UseKind, UseTree,
    def::{CtorOf, DefKind, Res},
    def_id::{CRATE_DEF_ID, CRATE_DEF_INDEX, CrateNum, DefId, LOCAL_CRATE, LocalDefId, LocalModId},
    intravisit::{self, Visitor},
};
use rustc_lint::LateContext;
use rustc_middle::{
    middle::{
        codegen_fn_attrs::CodegenFnAttrFlags,
        privacy::Level,
        resolve::{MainDefinition, Reexport},
    },
    ty::{
        self, Adt, AssocKind, Dynamic, FnDef, Foreign, GenericParamDefKind, Ty, TyCtxt,
        TypeckResults, Visibility,
    },
};
use rustc_span::{ExpnKind, FileName, MacroKind, Span, Symbol, kw, sym};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Lints whose verdict depends on a visibility, and the declarations narrowing can silence
/// them on (`None`: any). An `#[expect]` of one of them in scope of a declaration, on it or on
/// any item or module around it up to the crate root, may go unfulfilled when the declaration
/// narrows, so the declaration keeps its visibility.
const VISIBILITY_LINTS: &[(&str, Option<&[Kind]>)] = &[
    ("warnings", None),
    ("unused", None),
    ("dead_code", None),
    ("unused_imports", Some(&[Kind::Use])),
    ("unreachable_pub", None),
    ("unnameable_types", None),
    ("private_interfaces", None),
    ("private_bounds", None),
    ("missing_docs", None),
    ("missing_debug_implementations", None),
    ("missing_copy_implementations", None),
    ("rustdoc::all", None),
    ("rustdoc::private_intra_doc_links", None),
    ("rustdoc::broken_intra_doc_links", None),
    ("rustdoc::missing_doc_code_examples", None),
    ("clippy::all", None),
    ("clippy::pedantic", None),
    ("clippy::restriction", None),
    ("clippy::style", None),
    ("clippy::nursery", None),
    ("clippy::must_use_candidate", Some(FNS)),
    ("clippy::missing_errors_doc", Some(FNS)),
    ("clippy::missing_panics_doc", Some(FNS)),
    ("clippy::missing_safety_doc", Some(FNS)),
    ("clippy::impl_trait_in_params", Some(FNS)),
    ("clippy::missing_inline_in_public_items", Some(FNS)),
    ("clippy::new_without_default", Some(FNS)),
    (
        "clippy::len_without_is_empty",
        Some(&[Kind::AssocFn, Kind::Trait]),
    ),
    ("clippy::iter_without_into_iter", Some(FNS)),
    ("clippy::into_iter_without_iter", Some(FNS)),
    ("clippy::return_self_not_must_use", Some(FNS)),
    ("clippy::partial_pub_fields", Some(&[Kind::Field])),
    ("clippy::pub_underscore_fields", Some(&[Kind::Field])),
    ("clippy::exhaustive_structs", Some(&[Kind::Struct])),
    ("clippy::exhaustive_enums", Some(&[Kind::Enum])),
    ("clippy::pub_with_shorthand", None),
    ("clippy::pub_without_shorthand", None),
    (
        "clippy::field_scoped_visibility_modifiers",
        Some(&[Kind::Field]),
    ),
    ("clippy::redundant_pub_crate", None),
    ("clippy::module_name_repetitions", None),
    ("clippy::single_call_fn", Some(FNS)),
    ("clippy::pub_use", Some(&[Kind::Use])),
    ("clippy::missing_docs_in_private_items", None),
    ("clippy::missing_trait_methods", None),
    ("clippy::wrong_self_convention", Some(FNS)),
    ("clippy::trivially_copy_pass_by_ref", Some(FNS)),
    ("clippy::large_types_passed_by_value", Some(FNS)),
    ("clippy::unnecessary_wraps", Some(FNS)),
    ("clippy::needless_pass_by_value", Some(FNS)),
    ("clippy::needless_pass_by_ref_mut", Some(FNS)),
    ("clippy::unused_self", Some(FNS)),
    ("clippy::ptr_arg", Some(FNS)),
    ("clippy::upper_case_acronyms", None),
    ("clippy::enum_variant_names", Some(&[Kind::Enum])),
    (
        "clippy::struct_field_names",
        Some(&[Kind::Struct, Kind::Field]),
    ),
    ("clippy::box_collection", None),
    ("clippy::rc_buffer", None),
    ("clippy::vec_box", None),
    ("clippy::option_option", None),
    ("clippy::linkedlist", None),
    ("clippy::redundant_allocation", None),
    ("clippy::fn_params_excessive_bools", Some(FNS)),
    ("clippy::struct_excessive_bools", Some(&[Kind::Struct])),
    ("clippy::implicit_hasher", None),
    ("clippy::inherent_to_string", Some(FNS)),
    ("clippy::missing_const_for_fn", Some(FNS)),
    ("clippy::same_name_method", Some(FNS)),
];

const FNS: &[Kind] = &[Kind::Fn, Kind::AssocFn];

pub fn crate_root(tcx: TyCtxt<'_>, krate: CrateNum) -> Option<String> {
    let span = tcx.def_span(DefId {
        krate,
        index: CRATE_DEF_INDEX,
    });
    let location = tcx.sess.source_map().lookup_char_pos(span.lo());
    workspace_path(&location.file.name)
}

fn features(tcx: TyCtxt<'_>) -> Vec<String> {
    let mut features: Vec<String> = tcx
        .sess
        .config
        .iter()
        .filter(|(name, _)| *name == sym::feature)
        .filter_map(|(_, value)| value.map(|value| value.to_string()))
        .collect();
    features.sort();
    features
}

#[derive(Default)]
pub struct Collector {
    /// Uses per crate root of the used declaration.
    uses: BTreeMap<String, BTreeSet<UseFact>>,
    keys: HashMap<DefId, Option<String>>,
    roots: HashMap<CrateNum, Option<String>>,
    seen_expansions: BTreeSet<String>,
    /// The import the latest `record_import` lookup went through.
    last_import: Option<DefId>,
}

fn files(tcx: TyCtxt<'_>) -> Vec<(String, String)> {
    let mut files: Vec<(String, String)> = tcx
        .sess
        .source_map()
        .files()
        .iter()
        .filter(|file| file.cnum == LOCAL_CRATE)
        .filter_map(|file| {
            let path = workspace_path(&file.name)?;
            let hash = file.src_hash.to_string();
            // `include_bytes!` files are hashed by rustc as text it never had; hash their bytes
            // as the report will. A text file that differs from what rustc read keeps rustc's
            // hash, so that the report sees the change.
            let hash = match std::fs::read(&path) {
                Ok(bytes) if std::str::from_utf8(&bytes).is_err() => {
                    crate::hash_file(std::path::Path::new(&path), &hash).unwrap_or(hash)
                }
                _ => hash,
            };
            Some((path, hash))
        })
        .collect();
    files.sort();
    files.dedup();
    files
}

fn decls(cx: &LateContext<'_>) -> Vec<Decl> {
    let tcx = cx.tcx;
    let crate_name = tcx.crate_name(LOCAL_CRATE).to_string();
    let mut out = Vec::new();
    for local in definitions(tcx) {
        if local == CRATE_DEF_ID {
            continue;
        }
        let (use_tree, stmt) = match tcx.hir_node_by_def_id(local) {
            HirNode::Item(item) => match item.kind {
                ItemKind::Use(tree) => (Some(tree), None),
                _ => (None, None),
            },
            HirNode::NestedUseTree(tree) => {
                let owner = tcx.local_def_id_to_hir_id(local).owner;
                (
                    Some(*tree),
                    span_key(
                        tcx,
                        tcx.hir_item(rustc_hir::ItemId { owner_id: owner }).span,
                    ),
                )
            }
            _ => (None, None),
        };
        if use_tree.is_some_and(|tree| matches!(tree.kind, UseKind::Nested { .. })) {
            continue;
        }
        let Some(kind) = decl_kind(tcx, local) else {
            continue;
        };
        if tcx.def_span(local).from_expansion() {
            continue;
        }
        let module_id = tcx.parent_module_from_def_id(local).to_def_id();
        let declared = match tcx.visibility(local) {
            Visibility::Public => None,
            Visibility::Restricted(scope) => Some(module_path(tcx, scope.to_def_id())),
        };
        let module = module_path(tcx, module_id);
        if declared.as_ref() == Some(&module) {
            continue;
        }
        let Some(decl_key) = key(tcx, local.to_def_id()) else {
            continue;
        };
        let name = match use_tree.map(|tree| tree.kind) {
            Some(UseKind::Single(ident)) => ident.to_string(),
            Some(_) => "*".to_owned(),
            None => tcx
                .opt_item_name(local.to_def_id())
                .map_or_else(|| "_".to_owned(), |name| name.as_str().to_owned()),
        };
        let parent_def = match kind {
            Kind::Field => Some(tcx.local_parent(local).to_def_id()),
            Kind::AssocFn | Kind::AssocConst | Kind::AssocTy => {
                self_adt(tcx, tcx.local_parent(local))
            }
            _ => None,
        };
        let parent = parent_def.and_then(|parent| key(tcx, parent));
        let parent_name = match parent_def {
            Some(parent) => tcx
                .opt_item_name(parent)
                .map(|name| name.as_str().to_owned()),
            None => Some(module.last().cloned().unwrap_or_else(|| crate_name.clone())),
        };
        out.push(Decl {
            key: decl_key,
            kind,
            name,
            module,
            declared,
            stmt,
            parent,
            parent_name,
            exported: level(cx, local) >= 3,
            pinned: pin_reason(cx, local),
        });
    }
    out
}

fn interface_edges(cx: &LateContext<'_>, collector: &mut Collector, edges: &mut BTreeSet<Edge>) {
    let tcx = cx.tcx;
    for owner in tcx.hir_crate_items(()).owners() {
        let local = owner.def_id;
        let upper = match tcx.def_kind(local) {
            DefKind::Impl { of_trait: false } => self_adt(tcx, local).and_then(|adt| key(tcx, adt)),
            DefKind::Impl { of_trait: true }
            | DefKind::Mod
            | DefKind::Use
            | DefKind::ExternCrate
            | DefKind::Macro(_)
            | DefKind::GlobalAsm
            | DefKind::ForeignMod => None,
            DefKind::AssocFn | DefKind::AssocConst { .. } | DefKind::AssocTy => {
                match tcx.def_kind(tcx.local_parent(local)) {
                    DefKind::Trait => key(tcx, tcx.local_parent(local).to_def_id()),
                    DefKind::Impl { of_trait: false } => key(tcx, local.to_def_id()),
                    _ => None,
                }
            }
            _ => key(tcx, local.to_def_id()),
        };
        if upper.is_none() {
            continue;
        }
        let mut visitor = Interface {
            tcx,
            collector,
            upper,
            edges,
        };
        match tcx.hir_owner_node(owner) {
            OwnerNode::Item(item) => visitor.visit_item(item),
            OwnerNode::TraitItem(item) => visitor.visit_trait_item(item),
            OwnerNode::ImplItem(item) => visitor.visit_impl_item(item),
            OwnerNode::ForeignItem(item) => visitor.visit_foreign_item(item),
            _ => {}
        }
    }
}

fn names(cx: &LateContext<'_>, collector: &mut Collector, decls: &[Decl], root: &str) -> Names {
    let tcx = cx.tcx;
    let decl_keys: BTreeSet<String> = decls.iter().map(|decl| decl.key.clone()).collect();
    let mut names = Names::default();
    let mut documented = definitions(tcx);
    documented.push(CRATE_DEF_ID);
    documented.sort_by_key(|local| local.local_def_index);
    documented.dedup();
    for local in documented {
        if matches!(
            tcx.def_kind(local),
            DefKind::TyParam
                | DefKind::ConstParam
                | DefKind::LifetimeParam
                | DefKind::Closure
                | DefKind::AnonConst
                | DefKind::OpaqueTy
                | DefKind::SyntheticCoroutineBody
        ) {
            continue;
        }
        let hir_id = tcx.local_def_id_to_hir_id(local);
        let doc: String = tcx
            .hir_attrs(hir_id)
            .iter()
            .filter_map(|attr| attr.doc_str_and_fragment_kind().map(|(doc, _, _)| doc))
            .map(|doc| doc.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        if doc.is_empty() {
            continue;
        }
        let module_id = if tcx.def_kind(local) == DefKind::Mod {
            local.to_def_id()
        } else {
            tcx.parent_module_from_def_id(local).to_def_id()
        };
        let module = module_path(tcx, module_id);
        let owner = doc_owner(tcx, local, &decl_keys);
        let public = owner.is_none() && level(cx, local) >= 3;
        for segments in crate::docs::link_targets(&doc) {
            names.doc_links.push(DocLink {
                segments,
                root: root.to_owned(),
                module: module.clone(),
                owner: owner.clone(),
                public,
            });
        }
        names.doctest.extend(crate::docs::doctest_paths(&doc));
    }
    for owner in tcx.hir_crate_items(()).owners() {
        let local = owner.def_id;
        if !matches!(tcx.def_kind(local), DefKind::Impl { of_trait: true }) {
            continue;
        }
        let Some(adt) = self_adt(tcx, local) else {
            continue;
        };
        let Some(adt_key) = collector.key(tcx, adt) else {
            continue;
        };
        let trait_id = tcx.impl_trait_id(local);
        for item in tcx.associated_items(trait_id).in_definition_order() {
            if matches!(item.kind, AssocKind::Fn { .. }) {
                names
                    .trait_methods
                    .insert((adt_key.clone(), item.name().to_string()));
            }
        }
    }
    names
}

#[expect(clippy::too_many_lines)]
fn graph(cx: &LateContext<'_>, collector: &mut Collector) -> Graph {
    let tcx = cx.tcx;
    let mut builder = GraphBuilder {
        cx,
        collector,
        index: HashMap::new(),
        modules: HashMap::new(),
        graph: Graph::default(),
    };
    let entry = tcx
        .entry_fn(())
        .and_then(|(def_id, _)| def_id.as_local())
        .into_iter()
        .chain(
            tcx.sess
                .is_test_crate()
                .then(|| tcx.resolutions(()).main_def)
                .flatten()
                .and_then(MainDefinition::opt_fn_def_id)
                .and_then(DefId::as_local),
        );
    for local in entry {
        let node = builder.node(local);
        builder.graph.nodes[node as usize].seed = true;
    }
    for owner in tcx.hir_crate_items(()).owners() {
        let local = owner.def_id;
        let node = builder.node(local);
        let mut reached = Vec::new();
        let mut marker = Marker {
            tcx,
            typeck: None,
            in_pat: false,
            ignore_variants: Vec::new(),
            out: &mut reached,
        };
        match tcx.hir_owner_node(owner) {
            OwnerNode::Item(item) => match item.kind {
                ItemKind::Struct(..) | ItemKind::Union(..) | ItemKind::Enum(..) => {
                    let adt = tcx.adt_def(local);
                    for variant in adt.variants() {
                        if let Some(variant_id) = variant.def_id.as_local()
                            && adt.is_enum()
                        {
                            let child = builder.node(variant_id);
                            builder.set_parent(child, node);
                        }
                        for field in &variant.fields {
                            if let Some(field_id) = field.did.as_local() {
                                let child = builder.node(field_id);
                                builder.set_parent(child, node);
                            }
                        }
                    }
                    marker.visit_item(item);
                }
                ItemKind::Use(tree) if matches!(tree.kind, UseKind::Nested { .. }) => {
                    // Each leaf has its own re-export edge and needs a matching graph node.
                    for import in nested_use_ids(tree) {
                        let import_node = builder.node(import);
                        let HirNode::NestedUseTree(leaf) = tcx.hir_node_by_def_id(import) else {
                            continue;
                        };
                        for res in leaf.prefix.res.present_items() {
                            marker.handle_res(res);
                        }
                        for target in marker.out.drain(..) {
                            builder.edge(import_node, target);
                        }
                    }
                }
                ItemKind::ForeignMod { .. } => {}
                ItemKind::Trait { .. } => {
                    for item_id in tcx.associated_item_def_ids(local) {
                        if let Some(item_local) = item_id.as_local() {
                            if tcx.def_kind(item_local) == DefKind::AssocTy {
                                marker.out.push(item_local);
                            }
                            let child = builder.node(item_local);
                            builder.set_parent(child, node);
                        }
                    }
                    marker.visit_item(item);
                }
                ItemKind::Impl(impl_) => {
                    if impl_.of_trait.is_some() {
                        let trait_node = tcx
                            .impl_trait_id(local)
                            .as_local()
                            .map(|trait_id| builder.node(trait_id));
                        let adt_node = self_adt(tcx, local)
                            .and_then(DefId::as_local)
                            .map(|adt| builder.node(adt));
                        builder.graph.nodes[node as usize].unsolved = Some((trait_node, adt_node));
                    }
                    marker.visit_item(item);
                }
                _ => marker.visit_item(item),
            },
            OwnerNode::TraitItem(item) => {
                if let Some(trait_id) = tcx.trait_of_assoc(local.to_def_id()) {
                    marker.check(trait_id);
                }
                marker.visit_trait_item(item);
            }
            OwnerNode::ImplItem(item) => {
                let impl_id = tcx.local_parent(local);
                if matches!(tcx.def_kind(impl_id), DefKind::Impl { of_trait: true }) {
                    let trait_id = tcx.impl_trait_id(impl_id);
                    let ignored = tcx.is_automatically_derived(impl_id.to_def_id())
                        && find_attr!(tcx, trait_id, RustcTrivialFieldReads(..));
                    let trait_item = tcx
                        .trait_item_of(local.to_def_id())
                        .and_then(DefId::as_local)
                        .map(|item| builder.node(item));
                    let adt_node = self_adt(tcx, impl_id)
                        .and_then(DefId::as_local)
                        .map(|adt| builder.node(adt));
                    builder.graph.nodes[node as usize].unsolved = Some((trait_item, adt_node));
                    if !ignored {
                        marker.visit_impl_item(item);
                    }
                } else {
                    if let Some(adt) = self_adt(tcx, impl_id) {
                        marker.check(adt);
                        if let Some(adt) = adt.as_local() {
                            let parent = builder.node(adt);
                            builder.set_parent(node, parent);
                        }
                    }
                    marker.visit_impl_item(item);
                }
            }
            OwnerNode::ForeignItem(item) => marker.visit_foreign_item(item),
            _ => {}
        }
        for target in reached {
            builder.edge(node, target);
        }
    }
    builder.graph.edges.sort_unstable();
    builder.graph.edges.dedup();
    builder.graph
}

impl Collector {
    fn key(&mut self, tcx: TyCtxt<'_>, def_id: DefId) -> Option<String> {
        self.keys
            .entry(def_id)
            .or_insert_with(|| key(tcx, def_id))
            .clone()
    }

    fn crate_root(&mut self, tcx: TyCtxt<'_>, krate: CrateNum) -> Option<String> {
        self.roots
            .entry(krate)
            .or_insert_with(|| crate_root(tcx, krate))
            .clone()
    }

    fn record(&mut self, tcx: TyCtxt<'_>, def_id: DefId, from: LocalModId) {
        for target in needed(tcx, def_id) {
            self.record_exact(tcx, target, from);
        }
    }

    fn record_exact(&mut self, tcx: TyCtxt<'_>, target: DefId, from: LocalModId) {
        let Some(key) = self.key(tcx, target) else {
            return;
        };
        let Some(root) = self.crate_root(tcx, target.krate) else {
            return;
        };
        let from = target
            .is_local()
            .then(|| module_path(tcx, from.to_def_id()));
        self.uses
            .entry(root)
            .or_default()
            .insert(UseFact { key, from });
    }

    fn record_ty<'tcx>(&mut self, tcx: TyCtxt<'tcx>, ty: Ty<'tcx>, from: LocalModId) {
        for arg in ty.walk() {
            let Some(ty) = arg.as_type() else { continue };
            match ty.kind() {
                Adt(adt, _) => self.record(tcx, adt.did(), from),
                FnDef(def_id, _) | Foreign(def_id) => self.record(tcx, def_id, from),
                Dynamic(predicates, ..) => {
                    if let Some(principal) = predicates.principal_def_id() {
                        self.record(tcx, principal, from);
                    }
                }
                _ => {}
            }
        }
    }

    /// The import a lookup of `name` in `module` went through, if any.
    fn record_import(
        &mut self,
        tcx: TyCtxt<'_>,
        module: DefId,
        name: Symbol,
        target: Option<DefId>,
        from: LocalModId,
    ) -> Option<DefId> {
        let children = match module.as_local() {
            Some(local) => tcx.module_children_local(local),
            None => tcx.module_children(module),
        };
        let child = children.iter().find(|child| {
            child.ident.name == name && (target.is_none() || child.res.opt_def_id() == target)
        })?;
        self.last_import = child.reexport_chain.first().copied().and_then(Reexport::id);
        if let Some(import) = self.last_import {
            self.record_exact(tcx, import, from);
        }
        child.res.opt_def_id()
    }

    pub fn path<'tcx>(&mut self, cx: &LateContext<'tcx>, path: &Path<'tcx>, hir_id: HirId) {
        let tcx = cx.tcx;
        let from = tcx.parent_module(hir_id);
        if let Some(def_id) = path.res.opt_def_id() {
            self.record(tcx, def_id, from);
        }
        for (index, segment) in path.segments.iter().enumerate() {
            if let Res::Def(_, def_id) = segment.res {
                self.record(tcx, def_id, from);
            }
            if index > 0
                && let Res::Def(DefKind::Mod, module) = path.segments[index - 1].res
                && let Some(target) = segment.res.opt_def_id().or_else(|| {
                    (index + 1 == path.segments.len())
                        .then(|| path.res.opt_def_id())
                        .flatten()
                })
            {
                self.record_import(tcx, module, segment.ident.name, Some(target), from);
            }
        }
        self.macro_path(cx, path.span, hir_id);
    }

    /// A bang-macro invocation leaves no path in HIR; recover the path from the call site's
    /// text and record the imports it went through.
    pub fn macro_path(&mut self, cx: &LateContext<'_>, span: Span, hir_id: HirId) {
        let tcx = cx.tcx;
        let mut span = span;
        while span.from_expansion() {
            let data = span.ctxt().outer_expn_data();
            let call_site = data.call_site;
            if let ExpnKind::Macro(MacroKind::Bang, _) = data.kind
                && !call_site.from_expansion()
                && let Ok(snippet) = tcx.sess.source_map().span_to_snippet(call_site)
                && let Some(site) = span_key(tcx, call_site)
                && self.seen_expansions.insert(site)
            {
                let from = tcx.parent_module(hir_id);
                let text: String = snippet
                    .split('!')
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect();
                let segments: Vec<&str> = text.trim_start_matches("::").split("::").collect();
                if segments.len() > 1 {
                    let mut module = match segments[0] {
                        "crate" => Some(CRATE_DEF_ID.to_def_id()),
                        "self" => Some(from.to_def_id()),
                        "super" => tcx.opt_parent(from.to_def_id()),
                        name => tcx
                            .crates(())
                            .iter()
                            .find(|&&krate| tcx.crate_name(krate).as_str() == name)
                            .map(|&krate| DefId {
                                krate,
                                index: CRATE_DEF_INDEX,
                            }),
                    };
                    if let Some(root) = module {
                        self.record_exact(tcx, root, from);
                    }
                    for segment in &segments[1..] {
                        let Some(current) = module else { break };
                        module =
                            self.record_import(tcx, current, Symbol::intern(segment), None, from);
                    }
                }
            }
            span = call_site;
        }
    }

    pub fn expr<'tcx>(&mut self, cx: &LateContext<'tcx>, expr: &'tcx Expr<'tcx>) {
        let tcx = cx.tcx;
        let from = tcx.parent_module(expr.hir_id);
        self.macro_path(cx, expr.span, expr.hir_id);
        let Some(results) = cx.typeck_results else {
            return;
        };
        if let Some(ty) = results.expr_ty_adjusted_opt(expr) {
            self.record_ty(tcx, ty, from);
        }
        if let Some(ty) = results.expr_ty_opt(expr) {
            self.record_ty(tcx, ty, from);
        }
        if let Some(args) = results.node_args_opt(expr.hir_id) {
            for arg in args {
                if let Some(ty) = arg.as_type() {
                    self.record_ty(tcx, ty, from);
                }
            }
        }
        match expr.kind {
            ExprKind::MethodCall(..) | ExprKind::Path(QPath::TypeRelative(..)) => {
                if let Some((_, def_id)) = results.type_dependent_def(expr.hir_id) {
                    self.record(tcx, def_id, from);
                }
            }
            ExprKind::Field(base, _) => {
                if let Some(base_ty) = results.expr_ty_adjusted_opt(base)
                    && let Adt(adt, _) = base_ty.peel_refs().kind()
                    && !adt.is_enum()
                    && let Some(index) = results.opt_field_index(expr.hir_id)
                {
                    self.record(tcx, adt.non_enum_variant().fields[index].did, from);
                }
            }
            ExprKind::Struct(qpath, fields, tail) => {
                if let Adt(adt, _) = results.expr_ty(expr).kind() {
                    let res = results.qpath_res(qpath, expr.hir_id);
                    let variant = adt.variant_of_res(res);
                    let mut named = BTreeSet::new();
                    for field in fields {
                        let index = results.field_index(field.hir_id);
                        named.insert(index);
                        self.record(tcx, variant.fields[index].did, from);
                    }
                    if let StructTailExpr::Base(_) = tail {
                        for (index, field) in variant.fields.iter_enumerated() {
                            if !named.contains(&index) {
                                self.record(tcx, field.did, from);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    pub fn pat<'tcx>(&mut self, cx: &LateContext<'tcx>, pat: &'tcx Pat<'tcx>) {
        let tcx = cx.tcx;
        let from = tcx.parent_module(pat.hir_id);
        let Some(results) = cx.typeck_results else {
            return;
        };
        if let Some(ty) = results.node_type_opt(pat.hir_id) {
            self.record_ty(tcx, ty, from);
        }
        if let PatKind::Struct(qpath, fields, _) = pat.kind
            && let Some(ty) = results.node_type_opt(pat.hir_id)
            && let Adt(adt, _) = ty.kind()
        {
            let variant = adt.variant_of_res(results.qpath_res(&qpath, pat.hir_id));
            for field in fields {
                let index = results.field_index(field.hir_id);
                self.record(tcx, variant.fields[index].did, from);
            }
        }
    }

    pub fn finish(&mut self, cx: &LateContext<'_>, dir: &std::path::Path) {
        let tcx = cx.tcx;
        let Some(root) = crate_root(tcx, LOCAL_CRATE) else {
            return;
        };
        let test = tcx.sess.opts.test;
        let session = facts::session_id(&root, test, tcx.stable_crate_id(LOCAL_CRATE).as_u64());
        let decls = decls(cx);
        let mut edges: BTreeSet<Edge> = BTreeSet::new();
        reexport_edges(tcx, self, &mut edges);
        interface_edges(cx, self, &mut edges);
        reach_edges(tcx, self, &mut edges);
        let names = names(cx, self, &decls, &root);
        let graph = graph(cx, self);
        let crate_facts = CrateFacts {
            decls,
            edges: edges.into_iter().collect(),
            graph,
        };
        let manifest = Manifest {
            version: facts::VERSION,
            crate_name: tcx.crate_name(LOCAL_CRATE).to_string(),
            root,
            test,
            features: features(tcx),
            files: files(tcx),
        };
        let file = format!("{session}.json");
        let mut result = facts::write_if_changed(&dir.join("crate").join(&file), &crate_facts)
            .and_then(|()| facts::write_if_changed(&dir.join("names").join(&file), &names));
        // Every crate this session used: an empty list too, so that a report can tell "uses
        // nothing" from "not collected". Folders of crates it did not use are cleared of this
        // session's stale list.
        if let Ok(entries) = std::fs::read_dir(dir.join("uses")) {
            for entry in entries.flatten() {
                let stale = entry.path().join(&file);
                let used = entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| self.uses.keys().any(|root| facts::sanitize(root) == name));
                if !used && stale.exists() {
                    let _ = std::fs::remove_file(stale);
                }
            }
        }
        for (target, uses) in &self.uses {
            let uses: Vec<&UseFact> = uses.iter().collect();
            result = result.and_then(|()| {
                facts::write_if_changed(
                    &dir.join("uses").join(facts::sanitize(target)).join(&file),
                    &uses,
                )
            });
        }
        // The manifest goes last: a session without one does not count as collected.
        result = result
            .and_then(|()| facts::write_if_changed(&dir.join("sessions").join(&file), &manifest));
        if let Err(error) = result {
            tcx.dcx().warn(format!(
                "`overscoped_visibility` could not write its facts to `{}`: {error}",
                dir.display()
            ));
        }
    }
}

/// Every import of the crate that some module's names go through: `use` ≥ binding for a single
/// import (E0364, E0365), a path by which the binding is exported for a glob.
fn reexport_edges(tcx: TyCtxt<'_>, collector: &mut Collector, edges: &mut BTreeSet<Edge>) {
    for owner in tcx.hir_crate_items(()).owners() {
        if tcx.def_kind(owner.def_id) != DefKind::Mod {
            continue;
        }
        for child in tcx.module_children_local(owner.def_id) {
            let Some(first) = child.reexport_chain.first() else {
                continue;
            };
            let (Reexport::Single(import) | Reexport::Glob(import)) = *first else {
                continue;
            };
            let binding = child
                .reexport_chain
                .get(1)
                .copied()
                .and_then(Reexport::id)
                .or_else(|| child.res.opt_def_id());
            let Some(binding) = binding else { continue };
            if !import.is_local() || !binding.is_local() {
                continue;
            }
            let why = match first {
                Reexport::Glob(_) => EdgeKind::Glob,
                _ => EdgeKind::Reexport,
            };
            for target in needed(tcx, binding) {
                if let (Some(lower), Some(upper)) =
                    (collector.key(tcx, target), collector.key(tcx, import))
                {
                    edges.insert(Edge { lower, upper, why });
                }
            }
        }
    }
}

/// The declarations a use of `def_id` needs to see: a constructor needs its struct and every
/// field, a variant or its field needs the enum, a trait item needs its trait.
pub fn needed(tcx: TyCtxt<'_>, def_id: DefId) -> Vec<DefId> {
    match tcx.def_kind(def_id) {
        DefKind::Ctor(CtorOf::Struct, _) => {
            let parent = tcx.parent(def_id);
            let mut out = vec![parent];
            out.extend(
                tcx.adt_def(parent)
                    .non_enum_variant()
                    .fields
                    .iter()
                    .map(|field| field.did),
            );
            out
        }
        DefKind::Ctor(CtorOf::Variant, _) => vec![tcx.parent(tcx.parent(def_id))],
        DefKind::Variant => vec![tcx.parent(def_id)],
        DefKind::Field => {
            let parent = tcx.parent(def_id);
            match tcx.def_kind(parent) {
                DefKind::Variant => vec![tcx.parent(parent)],
                _ => vec![def_id],
            }
        }
        DefKind::AssocFn | DefKind::AssocConst { .. } | DefKind::AssocTy => {
            let parent = tcx.parent(def_id);
            match tcx.def_kind(parent) {
                DefKind::Trait | DefKind::TraitAlias => vec![parent],
                DefKind::Impl { of_trait: true } => Vec::new(),
                _ => vec![def_id],
            }
        }
        DefKind::TyParam
        | DefKind::ConstParam
        | DefKind::LifetimeParam
        | DefKind::Closure
        | DefKind::AnonConst
        | DefKind::OpaqueTy => Vec::new(),
        _ => vec![def_id],
    }
}

/// `lower` is reachable through `upper`: what rustc's `EmbargoVisitor` propagates
/// reachability along, for the declarations that have a visibility of their own.
fn reach_edges(tcx: TyCtxt<'_>, collector: &mut Collector, edges: &mut BTreeSet<Edge>) {
    let mut push = |collector: &mut Collector, upper: DefId, components: Vec<DefId>| {
        let Some(upper_key) = collector.key(tcx, upper) else {
            return;
        };
        for component in components {
            if component.is_local()
                && component != upper
                && let Some(lower) = collector.key(tcx, component)
            {
                edges.insert(Edge {
                    lower,
                    upper: upper_key.clone(),
                    why: EdgeKind::Reach,
                });
            }
        }
    };
    for local in definitions(tcx) {
        let def_id = local.to_def_id();
        let mut components = Vec::new();
        match tcx.def_kind(local) {
            DefKind::Fn | DefKind::AssocFn => {
                let sig = tcx.fn_sig(def_id).instantiate_identity().skip_norm_wip();
                for ty in sig.skip_binder().inputs_and_output {
                    ty_components(ty, &mut components);
                }
                predicate_components(tcx, def_id, &mut components);
            }
            DefKind::Const { .. }
            | DefKind::Static { .. }
            | DefKind::TyAlias
            | DefKind::AssocConst { .. } => {
                ty_components(
                    tcx.type_of(def_id).instantiate_identity().skip_norm_wip(),
                    &mut components,
                );
                predicate_components(tcx, def_id, &mut components);
            }
            DefKind::Field => {
                ty_components(
                    tcx.type_of(def_id).instantiate_identity().skip_norm_wip(),
                    &mut components,
                );
            }
            DefKind::Struct | DefKind::Union | DefKind::Enum | DefKind::Trait => {
                predicate_components(tcx, def_id, &mut components);
                if tcx.def_kind(local) == DefKind::Enum {
                    for field in tcx.adt_def(def_id).all_fields() {
                        ty_components(
                            tcx.type_of(field.did)
                                .instantiate_identity()
                                .skip_norm_wip(),
                            &mut components,
                        );
                    }
                }
            }
            _ => continue,
        }
        // An item of a trait counts for the trait.
        let upper = match tcx.def_kind(local) {
            DefKind::AssocFn | DefKind::AssocConst { .. }
                if tcx.def_kind(tcx.local_parent(local)) == DefKind::Trait =>
            {
                tcx.local_parent(local).to_def_id()
            }
            _ => def_id,
        };
        push(collector, upper, components);
    }
}

/// Every local definition, the fields of structs and unions included.
pub fn definitions(tcx: TyCtxt<'_>) -> Vec<LocalDefId> {
    // `iter_local_def_id` depends on `analysis`, which a late lint pass runs inside of; the HIR
    // item list plus each ADT's fields covers the same declarations without the cycle.
    let mut out: Vec<LocalDefId> = tcx.hir_crate_items(()).definitions().collect();
    let fields: Vec<LocalDefId> = out
        .iter()
        .filter(|&&local| {
            matches!(
                tcx.def_kind(local),
                DefKind::Struct | DefKind::Union | DefKind::Enum
            )
        })
        .flat_map(|local| {
            let adt = tcx.adt_def(local.to_def_id());
            let mut ids: Vec<LocalDefId> = adt
                .all_fields()
                .filter_map(|field| field.did.as_local())
                .collect();
            if adt.is_enum() {
                ids.extend(
                    adt.variants()
                        .iter()
                        .filter_map(|variant| variant.def_id.as_local()),
                );
            }
            ids
        })
        .collect();
    let nested_uses: Vec<_> = out
        .iter()
        .filter_map(|&local| match tcx.hir_node_by_def_id(local) {
            HirNode::Item(item) => match item.kind {
                ItemKind::Use(tree) => Some(tree),
                _ => None,
            },
            _ => None,
        })
        .flat_map(nested_use_ids)
        .collect();
    out.extend(fields);
    out.extend(nested_uses);
    out.sort_by_key(|local| local.local_def_index);
    out.dedup();
    out
}

fn nested_use_ids(tree: UseTree<'_>) -> Vec<LocalDefId> {
    let mut ids = Vec::new();
    if let UseKind::Nested { items } = tree.kind {
        for &(child, _, id) in items {
            if matches!(child.kind, UseKind::Nested { .. }) {
                ids.extend(nested_use_ids(child));
            } else {
                ids.push(id);
            }
        }
    }
    ids
}

/// Why `local` must keep its written visibility, if it must.
fn pin_reason(cx: &LateContext<'_>, local: LocalDefId) -> Option<String> {
    let tcx = cx.tcx;
    let def_id = local.to_def_id();
    if find_attr!(
        tcx,
        def_id,
        ProcMacro | ProcMacroAttribute | ProcMacroDerive { .. }
    ) {
        return Some("a procedural macro must be `pub`".to_owned());
    }
    if tcx.def_kind(local).has_codegen_attrs()
        && tcx.codegen_fn_attrs(local).contains_extern_indicator()
    {
        return Some("it is an exported symbol".to_owned());
    }
    if shadows_trait_method(tcx, local) {
        return Some(
            "a trait method of the same name applies to its type, so a narrower visibility could \
             redirect a call to the trait method"
                .to_owned(),
        );
    }
    let kind = decl_kind(tcx, local);
    let mut current = Some(local);
    while let Some(id) = current {
        let hir_id = tcx.local_def_id_to_hir_id(id);
        let lint_checks = find_attr!(tcx.hir_attrs(hir_id), LintCheck(checks) => checks);
        for check in lint_checks.into_iter().flatten() {
            if !matches!(check.kind, LintCheckKind::Expect) {
                continue;
            }
            let Ok(text) = tcx.sess.source_map().span_to_snippet(check.attr_span) else {
                return Some("it is in scope of an `#[expect]` the lint cannot read".to_owned());
            };
            for lint in lint_paths(&text) {
                let normal = lint.trim_start_matches("rust::");
                if let Some((_, kinds)) = VISIBILITY_LINTS.iter().find(|(name, _)| *name == normal)
                    && kinds.is_none_or(|kinds| kind.is_some_and(|kind| kinds.contains(&kind)))
                    && may_trigger(tcx, local, normal)
                {
                    return Some(format!(
                        "an `#[expect({lint})]` in scope of it could go unfulfilled"
                    ));
                }
            }
        }
        current = tcx.opt_local_parent(id);
    }
    None
}

fn predicate_components(tcx: TyCtxt<'_>, def_id: DefId, out: &mut Vec<DefId>) {
    for (clause, _) in tcx.explicit_clauses_of(def_id).clauses {
        if let Some(trait_clause) = clause.as_trait_clause() {
            let trait_ref = trait_clause.skip_binder().trait_ref;
            out.push(trait_ref.def_id);
            for arg in trait_ref.args {
                if let Some(ty) = arg.as_type() {
                    ty_components(ty, out);
                }
            }
        }
    }
}

/// The definitions a type names, as rustc's reachability analysis walks it.
fn ty_components(ty: Ty<'_>, out: &mut Vec<DefId>) {
    for arg in ty.walk() {
        let Some(ty) = arg.as_type() else { continue };
        match ty.kind() {
            Adt(adt, _) => out.push(adt.did()),
            FnDef(def_id, _) | Foreign(def_id) => out.push(def_id),
            Dynamic(predicates, ..) => {
                if let Some(principal) = predicates.principal_def_id() {
                    out.push(principal);
                }
            }
            _ => {}
        }
    }
}

/// An inherent method that shares its name with a method of a trait implemented, or possibly
/// implemented, for its type: narrowing it can turn a call outside its new scope into a call of
/// the trait method, which `unconditional_recursion` catches only when it recurses.
fn shadows_trait_method(tcx: TyCtxt<'_>, local: LocalDefId) -> bool {
    if tcx.def_kind(local) != DefKind::AssocFn {
        return false;
    }
    let impl_id = tcx.local_parent(local);
    if tcx.def_kind(impl_id) != (DefKind::Impl { of_trait: false }) {
        return false;
    }
    let Some(name) = tcx.opt_item_name(local.to_def_id()) else {
        return false;
    };
    let self_ty = tcx.type_of(impl_id).instantiate_identity().skip_norm_wip();
    let candidates = [
        self_ty,
        Ty::new_imm_ref(tcx, tcx.lifetimes.re_erased, self_ty),
        Ty::new_mut_ref(tcx, tcx.lifetimes.re_erased, self_ty),
    ];
    tcx.all_traits_including_private().any(|trait_id| {
        tcx.associated_items(trait_id)
            .filter_by_name_unhygienic(name)
            .any(|item| matches!(item.kind, AssocKind::Fn { .. }))
            && candidates.iter().any(|&ty| {
                let mut found = false;
                tcx.for_each_relevant_impl(trait_id, ty, |_| found = true);
                found
            })
    })
}

fn decl_kind(tcx: TyCtxt<'_>, local: LocalDefId) -> Option<Kind> {
    let kind = match tcx.def_kind(local) {
        DefKind::Mod => Kind::Mod,
        DefKind::Use => Kind::Use,
        DefKind::Struct => Kind::Struct,
        DefKind::Union => Kind::Union,
        DefKind::Enum => Kind::Enum,
        DefKind::Trait => Kind::Trait,
        DefKind::TraitAlias => Kind::TraitAlias,
        DefKind::TyAlias => Kind::TyAlias,
        DefKind::ForeignTy => Kind::ForeignTy,
        DefKind::Fn => Kind::Fn,
        DefKind::Const { .. } => Kind::Const,
        DefKind::Static { .. } => Kind::Static,
        DefKind::AssocFn | DefKind::AssocConst { .. } | DefKind::AssocTy => {
            if !matches!(
                tcx.def_kind(tcx.local_parent(local)),
                DefKind::Impl { of_trait: false }
            ) {
                return None;
            }
            match tcx.def_kind(local) {
                DefKind::AssocFn => Kind::AssocFn,
                DefKind::AssocTy => Kind::AssocTy,
                _ => Kind::AssocConst,
            }
        }
        DefKind::Field => {
            if !matches!(
                tcx.def_kind(tcx.local_parent(local)),
                DefKind::Struct | DefKind::Union
            ) {
                return None;
            }
            Kind::Field
        }
        _ => return None,
    };
    Some(kind)
}

/// Collects the local definitions the paths of an item's interface resolve to: its generics,
/// bounds, signature and field types, never its body.
struct Interface<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    collector: &'a mut Collector,
    /// The declaration whose interface is being walked.
    upper: Option<String>,
    edges: &'a mut BTreeSet<Edge>,
}

impl<'tcx> Visitor<'tcx> for Interface<'_, 'tcx> {
    fn visit_path(&mut self, path: &Path<'tcx>, _: HirId) {
        if let Some(upper) = &self.upper
            && let Some(def_id) = path.res.opt_def_id()
        {
            for target in needed(self.tcx, def_id) {
                if target.is_local()
                    && let Some(lower) = self.collector.key(self.tcx, target)
                    && lower != *upper
                {
                    self.edges.insert(Edge {
                        lower,
                        upper: upper.clone(),
                        why: EdgeKind::Interface,
                    });
                }
            }
        }
        intravisit::walk_path(self, path);
    }

    fn visit_field_def(&mut self, field: &'tcx FieldDef<'tcx>) {
        let tcx = self.tcx;
        let parent = tcx.local_parent(field.def_id);
        // A struct field counts with its own visibility; a variant field with the enum's.
        let upper = if matches!(tcx.def_kind(parent), DefKind::Variant) {
            self.upper.clone()
        } else if tcx.visibility(field.def_id).is_public()
            || matches!(tcx.visibility(field.def_id), Visibility::Restricted(scope) if scope.to_def_id() != tcx.parent_module_from_def_id(field.def_id).to_def_id())
        {
            key(tcx, field.def_id.to_def_id())
        } else {
            None
        };
        let saved = std::mem::replace(&mut self.upper, upper);
        intravisit::walk_field_def(self, field);
        self.upper = saved;
    }

    fn visit_use(&mut self, _: &'tcx UseTree<'tcx>, _: HirId, _: LocalDefId) {}
}

/// The lint paths an attribute's text names, e.g. `expect(clippy::x, reason = "..")`.
fn lint_paths(text: &str) -> Vec<&str> {
    let inner = text.split_once('(').map_or("", |(_, rest)| {
        rest.rsplit_once(')').map_or(rest, |(inner, _)| inner)
    });
    inner
        .split(',')
        .map(str::trim)
        .filter(|item| !item.contains('='))
        .collect()
}

/// Whether `lint` can fire on `local` at all, for the lints that look only at some names or
/// signatures.
fn may_trigger(tcx: TyCtxt<'_>, local: LocalDefId, lint: &str) -> bool {
    let name = tcx.opt_item_name(local.to_def_id());
    let named = |names: &[&str]| name.is_some_and(|name| names.contains(&name.as_str()));
    match lint {
        "clippy::impl_trait_in_params" => tcx.generics_of(local).own_params.iter().any(|param| {
            matches!(
                param.kind,
                GenericParamDefKind::Type {
                    synthetic: true,
                    ..
                }
            )
        }),
        "clippy::new_without_default" => named(&["new"]),
        "clippy::len_without_is_empty" => named(&["len"]) || tcx.def_kind(local) == DefKind::Trait,
        "clippy::iter_without_into_iter" => named(&["iter", "iter_mut"]),
        "clippy::inherent_to_string" => named(&["to_string"]),
        "clippy::fn_params_excessive_bools" => tcx
            .fn_sig(local)
            .instantiate_identity()
            .skip_norm_wip()
            .skip_binder()
            .inputs()
            .iter()
            .any(|input| input.is_bool()),
        "clippy::struct_excessive_bools" => {
            tcx.def_kind(local) != DefKind::Struct
                || tcx.adt_def(local).all_fields().any(|field| {
                    tcx.type_of(field.did)
                        .instantiate_identity()
                        .skip_norm_wip()
                        .is_bool()
                })
        }
        _ => true,
    }
}

pub fn module_path(tcx: TyCtxt<'_>, module: DefId) -> ModPath {
    tcx.def_path(module)
        .data
        .iter()
        .filter_map(|data| data.data.get_opt_name())
        .map(|name| name.as_str().to_owned())
        .collect()
}

/// rustc's dead-code marking, kept as a graph: for each definition, what visiting it marks.
struct Marker<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    typeck: Option<&'tcx TypeckResults<'tcx>>,
    in_pat: bool,
    ignore_variants: Vec<DefId>,
    out: &'a mut Vec<LocalDefId>,
}

impl<'tcx> Marker<'_, 'tcx> {
    fn check(&mut self, def_id: DefId) {
        let def_id = match self.tcx.def_kind(def_id) {
            DefKind::Ctor(..) => self.tcx.parent(def_id),
            _ => def_id,
        };
        if let Some(local) = def_id.as_local() {
            self.out.push(local);
        }
    }

    fn handle_res(&mut self, res: Res) {
        match res {
            Res::Def(DefKind::Ctor(CtorOf::Variant, ..), ctor) => {
                if self.in_pat {
                    return;
                }
                let variant = self.tcx.parent(ctor);
                self.check(self.tcx.parent(variant));
                if !self.ignore_variants.contains(&ctor) {
                    self.check(variant);
                }
            }
            Res::Def(DefKind::Variant, variant) => {
                if self.in_pat {
                    return;
                }
                self.check(self.tcx.parent(variant));
                if !self.ignore_variants.contains(&variant) {
                    self.check(variant);
                }
            }
            Res::Def(_, def_id) => self.check(def_id),
            Res::SelfTyParam { trait_ } => self.check(trait_),
            Res::SelfTyAlias { alias_to, .. } => self.check(alias_to),
            _ => {}
        }
    }

    fn field_pattern(
        &mut self,
        pat: &Pat<'_>,
        res: Res,
        indices: impl IntoIterator<Item = (usize, bool)>,
    ) {
        let Some(typeck) = self.typeck else { return };
        let Adt(adt, _) = typeck.node_type(pat.hir_id).kind() else {
            return;
        };
        self.check(adt.did());
        let variant = adt.variant_of_res(res);
        for (index, wild) in indices {
            if !wild && let Some(field) = variant.fields.get(rustc_abi::FieldIdx::from_usize(index))
            {
                self.check(field.did);
            }
        }
    }

    fn handle_assign(&mut self, expr: &'tcx Expr<'tcx>) {
        let Some(typeck) = self.typeck else { return };
        if typeck
            .expr_adjustments(expr)
            .iter()
            .any(|adjustment| matches!(adjustment.kind, ty::adjustment::Adjust::Deref(_)))
        {
            self.visit_expr(expr);
        } else if let ExprKind::Field(base, ..) = expr.kind {
            self.handle_assign(base);
        } else {
            self.visit_expr(expr);
        }
    }
}

impl<'tcx> Visitor<'tcx> for Marker<'_, 'tcx> {
    fn visit_nested_body(&mut self, body: BodyId) {
        let saved = self.typeck.replace(self.tcx.typeck_body(body));
        let body = self.tcx.hir_body(body);
        self.visit_body(body);
        self.typeck = saved;
    }

    fn visit_expr(&mut self, expr: &'tcx Expr<'tcx>) {
        if let Some(typeck) = self.typeck {
            match expr.kind {
                ExprKind::Path(ref qpath @ QPath::TypeRelative(..)) => {
                    self.handle_res(typeck.qpath_res(qpath, expr.hir_id));
                }
                ExprKind::MethodCall(..) => {
                    if let Some(def_id) = typeck.type_dependent_def_id(expr.hir_id) {
                        self.check(def_id);
                    }
                }
                ExprKind::Field(base, ..) => {
                    if let Some(index) = typeck.opt_field_index(expr.hir_id)
                        && let Adt(adt, _) = typeck.expr_ty_adjusted(base).kind()
                    {
                        self.check(adt.non_enum_variant().fields[index].did);
                    }
                }
                ExprKind::Struct(qpath, fields, _) => {
                    self.handle_res(typeck.qpath_res(qpath, expr.hir_id));
                    if let Adt(adt, _) = typeck.expr_ty(expr).kind()
                        && adt.is_union()
                        && adt.non_enum_variant().fields.len() > 1
                    {
                        for field in fields {
                            let index = typeck.field_index(field.hir_id);
                            self.check(adt.non_enum_variant().fields[index].did);
                        }
                    }
                }
                ExprKind::Assign(lhs, ..) => self.handle_assign(lhs),
                _ => {}
            }
        }
        intravisit::walk_expr(self, expr);
    }

    fn visit_arm(&mut self, arm: &'tcx Arm<'tcx>) {
        let len = self.ignore_variants.len();
        arm.pat.walk(|pat| match &pat.kind {
            PatKind::Or(_) => false,
            PatKind::Expr(PatExpr {
                kind: PatExprKind::Path(QPath::Resolved(_, path)),
                ..
            })
            | PatKind::TupleStruct(QPath::Resolved(_, path), ..)
            | PatKind::Struct(QPath::Resolved(_, path), ..) => {
                if let Res::Def(DefKind::Variant | DefKind::Ctor(CtorOf::Variant, ..), id) =
                    path.res
                {
                    self.ignore_variants.push(id);
                }
                true
            }
            _ => true,
        });
        intravisit::walk_arm(self, arm);
        self.ignore_variants.truncate(len);
    }

    fn visit_pat(&mut self, pat: &'tcx Pat<'tcx>) {
        self.in_pat = true;
        if let Some(typeck) = self.typeck {
            match pat.kind {
                PatKind::Struct(ref qpath, fields, _) => {
                    let res = typeck.qpath_res(qpath, pat.hir_id);
                    let indices = fields.iter().map(|field| {
                        (
                            typeck.field_index(field.hir_id).as_usize(),
                            matches!(field.pat.kind, PatKind::Wild),
                        )
                    });
                    self.field_pattern(pat, res, indices);
                }
                PatKind::TupleStruct(ref qpath, fields, dotdot) => {
                    let res = typeck.qpath_res(qpath, pat.hir_id);
                    let total = match typeck.node_type(pat.hir_id).kind() {
                        Adt(adt, _) => adt.variant_of_res(res).fields.len(),
                        _ => fields.len(),
                    };
                    let dotdot = dotdot.as_opt_usize().unwrap_or(fields.len());
                    let missing = total.saturating_sub(fields.len());
                    let indices = fields.iter().enumerate().map(|(index, field)| {
                        (
                            if index < dotdot {
                                index
                            } else {
                                index + missing
                            },
                            matches!(field.kind, PatKind::Wild),
                        )
                    });
                    self.field_pattern(pat, res, indices);
                }
                _ => {}
            }
        }
        intravisit::walk_pat(self, pat);
        self.in_pat = false;
    }

    fn visit_pat_expr(&mut self, expr: &'tcx PatExpr<'tcx>) {
        if let PatExprKind::Path(qpath) = &expr.kind
            && let Some(typeck) = self.typeck
        {
            if let Adt(adt, _) = typeck.node_type(expr.hir_id).kind() {
                self.check(adt.did());
            }
            self.handle_res(typeck.qpath_res(qpath, expr.hir_id));
        }
        intravisit::walk_pat_expr(self, expr);
    }

    fn visit_path(&mut self, path: &Path<'tcx>, _: HirId) {
        self.handle_res(path.res);
        intravisit::walk_path(self, path);
    }

    fn visit_anon_const(&mut self, constant: &'tcx AnonConst) {
        let in_pat = std::mem::replace(&mut self.in_pat, false);
        intravisit::walk_anon_const(self, constant);
        self.in_pat = in_pat;
    }

    fn visit_inline_const(&mut self, constant: &'tcx ConstBlock) {
        let in_pat = std::mem::replace(&mut self.in_pat, false);
        intravisit::walk_inline_const(self, constant);
        self.in_pat = in_pat;
    }
}

struct GraphBuilder<'a, 'b, 'tcx> {
    cx: &'a LateContext<'tcx>,
    collector: &'b mut Collector,
    index: HashMap<LocalDefId, u32>,
    modules: HashMap<ModPath, u32>,
    graph: Graph,
}

impl GraphBuilder<'_, '_, '_> {
    fn node(&mut self, local: LocalDefId) -> u32 {
        if let Some(index) = self.index.get(&local) {
            return *index;
        }
        let tcx = self.cx.tcx;
        let index = u32::try_from(self.graph.nodes.len()).unwrap_or(u32::MAX);
        self.index.insert(local, index);
        let module = module_path(tcx, tcx.parent_module_from_def_id(local).to_def_id());
        let next = u32::try_from(self.modules.len()).unwrap_or(u32::MAX);
        let module_index = *self.modules.entry(module.clone()).or_insert_with(|| {
            self.graph.modules.push(module);
            next
        });
        let kind = tcx.def_kind(local);
        let hir_id = tcx.local_def_id_to_hir_id(local);
        let allowed = matches!(
            tcx.lint_level_spec_at_node(rustc_lint::builtin::DEAD_CODE, hir_id)
                .level(),
            rustc_lint::Allow | rustc_lint::Expect
        );
        let used_like = kind.has_codegen_attrs() && {
            let attrs = tcx.codegen_fn_attrs(local);
            attrs.contains_extern_indicator()
                || attrs.flags.contains(CodegenFnAttrFlags::USED_COMPILER)
                || attrs.flags.contains(CodegenFnAttrFlags::USED_LINKER)
        };
        let const_underscore = matches!(kind, DefKind::Const { .. })
            && tcx.opt_item_name(local.to_def_id()) == Some(kw::Underscore);
        let quiet = allowed
            || tcx
                .opt_item_name(local.to_def_id())
                .is_none_or(|name| name.as_str().starts_with('_'));
        let repr_fields_live = matches!(kind, DefKind::Struct | DefKind::Union) && {
            let repr = tcx.adt_def(local).repr();
            repr.c() || repr.transparent()
        };
        let key = self.collector.key(tcx, local.to_def_id());
        let in_trait_impl = matches!(
            kind,
            DefKind::AssocFn | DefKind::AssocConst { .. } | DefKind::AssocTy
        ) && matches!(
            tcx.def_kind(tcx.local_parent(local)),
            DefKind::Impl { of_trait: true }
        );
        let warned = !in_trait_impl
            && matches!(
                kind,
                DefKind::AssocConst { .. }
                    | DefKind::AssocTy
                    | DefKind::AssocFn
                    | DefKind::Fn
                    | DefKind::Static { .. }
                    | DefKind::Const { .. }
                    | DefKind::TyAlias
                    | DefKind::Enum
                    | DefKind::Union
                    | DefKind::ForeignTy
                    | DefKind::Trait
                    | DefKind::Struct
                    | DefKind::Variant
                    | DefKind::Field
            );
        self.graph.nodes.push(Node {
            key,
            warned,
            field: kind == DefKind::Field,
            module: module_index,
            level: level(self.cx, local),
            seed: allowed
                || used_like
                || const_underscore
                || kind == DefKind::GlobalAsm
                || find_attr!(tcx, local.to_def_id(), Lang(..)),
            quiet,
            parent: None,
            repr_fields_live,
            unsolved: None,
        });
        index
    }

    fn set_parent(&mut self, child: u32, parent: u32) {
        if let Some(node) = self.graph.nodes.get_mut(child as usize) {
            node.parent = Some(parent);
        }
    }

    fn edge(&mut self, from: u32, to: LocalDefId) {
        if matches!(
            self.cx.tcx.def_kind(to),
            DefKind::TyParam
                | DefKind::ConstParam
                | DefKind::LifetimeParam
                | DefKind::Closure
                | DefKind::AnonConst
                | DefKind::OpaqueTy
                | DefKind::SyntheticCoroutineBody
        ) {
            return;
        }
        let to = self.node(to);
        if from != to {
            self.graph.edges.push((from, to));
        }
    }
}

/// The declaration whose visibility rustdoc compares against a link in `local`'s docs.
fn doc_owner(tcx: TyCtxt<'_>, local: LocalDefId, decl_keys: &BTreeSet<String>) -> Option<String> {
    let def_id = local.to_def_id();
    let owner = match tcx.def_kind(local) {
        DefKind::Variant | DefKind::Ctor(..) => tcx.parent(def_id),
        DefKind::Field => match tcx.def_kind(tcx.local_parent(local)) {
            DefKind::Variant => tcx.parent(tcx.parent(def_id)),
            _ => def_id,
        },
        DefKind::AssocFn | DefKind::AssocConst { .. } | DefKind::AssocTy => {
            let parent = tcx.local_parent(local);
            match tcx.def_kind(parent) {
                DefKind::Trait => parent.to_def_id(),
                DefKind::Impl { of_trait: true } => self_adt(tcx, parent)?,
                _ => def_id,
            }
        }
        _ => def_id,
    };
    key(tcx, owner).filter(|key| decl_keys.contains(key))
}

/// A stable name for a declaration across sessions and crates: the file, line and column of its
/// name (of the whole statement for a `use`). `None` outside the workspace.
pub fn key(tcx: TyCtxt<'_>, def_id: DefId) -> Option<String> {
    let span = if tcx.def_kind(def_id) == DefKind::Use {
        tcx.def_span(def_id)
    } else {
        tcx.def_ident_span(def_id)
            .unwrap_or_else(|| tcx.def_span(def_id))
    };
    span_key(tcx, span)
}

pub fn span_key(tcx: TyCtxt<'_>, span: Span) -> Option<String> {
    let location = tcx.sess.source_map().lookup_char_pos(span.lo());
    let path = workspace_path(&location.file.name)?;
    Some(format!("{path}:{}:{}", location.line, location.col.0 + 1))
}

/// The path of a workspace source file relative to the workspace root (rustc's working
/// directory), or `None` for files elsewhere: the registry, the standard library, `OUT_DIR`.
fn workspace_path(name: &FileName) -> Option<String> {
    let FileName::Real(real) = name else {
        return None;
    };
    let path = real.local_path()?;
    let root = std::env::current_dir().ok()?;
    // A `#[path]` attribute that climbs out of a directory names one file in more than one way; one
    // key per file.
    let mut normal = std::path::PathBuf::new();
    for component in root.join(path).components() {
        match component {
            std::path::Component::ParentDir => {
                normal.pop();
            }
            std::path::Component::CurDir => {}
            other => normal.push(other),
        }
    }
    let relative = normal.strip_prefix(&root).ok()?;
    if relative.starts_with("target") {
        return None;
    }
    Some(relative.to_string_lossy().into_owned())
}

/// The local ADT an inherent impl is for.
fn self_adt(tcx: TyCtxt<'_>, impl_id: LocalDefId) -> Option<DefId> {
    match tcx
        .type_of(impl_id)
        .instantiate_identity()
        .skip_norm_wip()
        .kind()
    {
        Adt(adt, _) => Some(adt.did()),
        Foreign(def_id) => Some(def_id),
        _ => None,
    }
}

fn level(cx: &LateContext<'_>, def_id: LocalDefId) -> u8 {
    let visibilities = cx.effective_visibilities;
    if visibilities.is_public_at_level(def_id, Level::Direct) {
        4
    } else if visibilities.is_public_at_level(def_id, Level::Reexported) {
        3
    } else if visibilities.is_public_at_level(def_id, Level::Reachable) {
        2
    } else {
        u8::from(visibilities.is_public_at_level(def_id, Level::ReachableThroughImplTrait))
    }
}
