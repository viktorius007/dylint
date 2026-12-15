//! The report pass: read every session's facts, decide whether they can be trusted, solve, and
//! emit the findings that belong to this session.

use crate::{
    Context, OVERSCOPED_VISIBILITY,
    collect::{crate_root, definitions, key},
    facts::{self, CrateFacts, Decl, Edge, EdgeKind, Manifest, ModPath, Names, UseFact},
    solve,
};
use rustc_errors::{Applicability, DiagDecorator};
use rustc_hir::{self as hir, def_id::LOCAL_CRATE};
use rustc_lint::LateContext;
use rustc_session::Session;
use rustc_span::{BytePos, Span, Symbol};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    path::Path,
};

/// Makes Cargo re-run the report of this session whenever any fact, any workspace source file
/// a fact was drawn from, or any package manifest changes, so that a cached report never
/// outlives the facts it was made from.
pub fn register_depinfo(sess: &Session, context: &Context) {
    let Some(dir) = &context.dir else { return };
    let mut paths: Vec<String> = Vec::new();
    for sub in ["sessions", "crate", "names", "uses"] {
        let folder = dir.join(sub);
        paths.push(folder.to_string_lossy().into_owned());
        paths.extend(
            facts::json_files(&folder)
                .into_iter()
                .map(|path| path.to_string_lossy().into_owned()),
        );
    }
    if let Ok(entries) = std::fs::read_dir(dir.join("uses")) {
        for entry in entries.flatten() {
            paths.push(entry.path().to_string_lossy().into_owned());
            paths.extend(
                facts::json_files(&entry.path())
                    .into_iter()
                    .map(|path| path.to_string_lossy().into_owned()),
            );
        }
    }
    let mut sources = BTreeSet::new();
    for manifest in manifests(dir).values() {
        for (path, _) in &manifest.files {
            sources.insert(context.workspace.join(path).to_string_lossy().into_owned());
        }
    }
    paths.extend(sources);
    if let Some(workspace) = context.metadata.as_ref().as_ref() {
        paths.extend(
            workspace
                .manifests
                .iter()
                .map(|path| path.to_string_lossy().into_owned()),
        );
    }
    let mut depinfo = sess.file_depinfo.lock();
    for path in paths {
        depinfo.insert(Symbol::intern(&path));
    }
}

#[allow(clippy::too_many_lines)]
pub fn report(cx: &LateContext<'_>, dir: &Path, context: &Context) {
    let tcx = cx.tcx;
    let warn = |why: &str| {
        tcx.dcx().warn(format!(
            "`overscoped_visibility` reports nothing for `{}`: {why}; run the collect pass over \
             the whole workspace with the same arguments first",
            tcx.crate_name(LOCAL_CRATE)
        ));
    };
    let Some(root) = crate_root(tcx, LOCAL_CRATE) else {
        return;
    };
    let test = tcx.sess.opts.test;
    let session = facts::session_id(&root, test, tcx.stable_crate_id(LOCAL_CRATE).as_u64());
    let manifests = manifests(dir);
    let trusted = match facts::trusted(
        &context.workspace,
        &manifests,
        context.metadata.as_ref().as_ref(),
    ) {
        Ok(trusted) => trusted,
        Err(why) => return warn(&why),
    };
    if !trusted.contains(&session) {
        return warn("this session's own collect facts are missing or out of date");
    }
    let mut own: BTreeMap<String, CrateFacts> = BTreeMap::new();
    for (id, manifest) in &manifests {
        if manifest.root == root && trusted.contains(id) {
            let Some(crate_facts) = facts::read(&dir.join("crate").join(format!("{id}.json")))
            else {
                return warn(&format!("the facts of session `{id}` are incomplete"));
            };
            own.insert(id.clone(), crate_facts);
        }
    }
    let mut uses: BTreeMap<String, Vec<UseFact>> = BTreeMap::new();
    for path in facts::json_files(&dir.join("uses").join(facts::sanitize(&root))) {
        let Some(id) = path.file_stem().and_then(|stem| stem.to_str()) else {
            continue;
        };
        if !trusted.contains(id) {
            continue;
        }
        let Some(list) = facts::read::<Vec<UseFact>>(&path) else {
            return warn(&format!(
                "the uses recorded by session `{id}` are unreadable"
            ));
        };
        uses.insert(id.to_owned(), list);
    }
    let mut names: BTreeMap<String, Names> = BTreeMap::new();
    for id in &trusted {
        let Some(found) = facts::read(&dir.join("names").join(format!("{id}.json"))) else {
            return warn(&format!("the facts of session `{id}` are incomplete"));
        };
        names.insert(id.clone(), found);
    }

    // One declaration per key, across the crate's sessions.
    let mut decls: BTreeMap<String, Decl> = BTreeMap::new();
    for crate_facts in own.values() {
        for decl in &crate_facts.decls {
            decls
                .entry(decl.key.clone())
                .and_modify(|existing| {
                    existing.exported |= decl.exported;
                    if existing.pinned.is_none() {
                        existing.pinned.clone_from(&decl.pinned);
                    }
                })
                .or_insert_with(|| decl.clone());
        }
    }
    // A file compiled into another crate too has one visibility for both.
    let own_files: BTreeSet<&str> = manifests
        .iter()
        .filter(|&(id, manifest)| manifest.root == root && trusted.contains(id))
        .flat_map(|(_, manifest)| manifest.files.iter().map(|(path, _)| path.as_str()))
        .collect();
    let shared: BTreeSet<&str> = manifests
        .iter()
        .filter(|&(id, manifest)| manifest.root != root && trusted.contains(id))
        .flat_map(|(_, manifest)| manifest.files.iter().map(|(path, _)| path.as_str()))
        .filter(|path| own_files.contains(path))
        .collect();
    let trait_methods: BTreeSet<&(String, String)> = names
        .values()
        .flat_map(|names| names.trait_methods.iter())
        .collect();
    for decl in decls.values_mut() {
        let file = decl.key.rsplitn(3, ':').nth(2).unwrap_or_default();
        if shared.contains(file) {
            decl.pinned = Some("its file is compiled into more than one crate".to_owned());
        }
        if decl.pinned.is_none()
            && decl.kind == facts::Kind::AssocFn
            && let Some(parent) = &decl.parent
            && trait_methods.contains(&(parent.clone(), decl.name.clone()))
        {
            decl.pinned = Some(
                "a trait method of the same name is implemented for its type, so a narrower \
                 visibility could redirect a call to the trait method"
                    .to_owned(),
            );
        }
    }

    // What rustdoc resolves by name.
    let mut external: BTreeSet<String> = BTreeSet::new();
    let mut doc_uses: BTreeSet<(String, ModPath)> = BTreeSet::new();
    let mut doc_edges: BTreeSet<Edge> = BTreeSet::new();
    let mut by_name: BTreeMap<&str, Vec<&Decl>> = BTreeMap::new();
    for decl in decls.values() {
        by_name.entry(decl.name.as_str()).or_default().push(decl);
    }
    let qualifier = |segments: &[String]| -> Option<String> {
        let parent = segments
            .len()
            .checked_sub(2)
            .map(|index| &segments[index])?;
        (!matches!(parent.as_str(), "crate" | "self" | "super" | "Self")).then(|| parent.clone())
    };
    for found in names.values() {
        for link in &found.doc_links {
            let Some(last) = link.segments.last() else {
                continue;
            };
            let parent = qualifier(&link.segments);
            for decl in by_name.get(last.as_str()).into_iter().flatten() {
                if parent
                    .as_ref()
                    .is_some_and(|parent| decl.parent_name.as_ref() != Some(parent))
                {
                    continue;
                }
                if link.root == root {
                    doc_uses.insert((decl.key.clone(), link.module.clone()));
                    if link.public {
                        external.insert(decl.key.clone());
                    }
                    if let Some(owner) = &link.owner
                        && *owner != decl.key
                    {
                        doc_edges.insert(Edge {
                            lower: decl.key.clone(),
                            upper: owner.clone(),
                            why: EdgeKind::DocLink,
                        });
                    }
                } else if decl.exported {
                    external.insert(decl.key.clone());
                }
            }
        }
        for path in &found.doctest {
            for segment in path {
                for decl in by_name.get(segment.as_str()).into_iter().flatten() {
                    if decl.exported {
                        external.insert(decl.key.clone());
                    }
                }
            }
        }
    }

    let outcome = solve::solve(&solve::Input {
        decls: &decls,
        uses: &uses,
        own: &own,
        doc_edges: &doc_edges,
        external: &external,
        doc_uses: &doc_uses,
    });

    // This session reports its own declarations; a test build only those the main build of the
    // same target does not have.
    let main_keys: BTreeSet<&str> = if test {
        manifests
            .iter()
            .filter(|&(id, manifest)| {
                manifest.root == root && !manifest.test && own.contains_key(id)
            })
            .flat_map(|(id, _)| own[id].decls.iter().map(|decl| decl.key.as_str()))
            .collect()
    } else {
        BTreeSet::new()
    };
    let mine: BTreeSet<&str> = own
        .get(&session)
        .map(|facts| facts.decls.iter().map(|decl| decl.key.as_str()).collect())
        .unwrap_or_default();
    let reported: BTreeSet<&str> = mine
        .iter()
        .copied()
        .filter(|key| !main_keys.contains(key))
        .filter(|&key| {
            let decl = &decls[key];
            outcome.finals.get(key) != Some(&decl.declared)
        })
        .collect();
    let mut findings = Vec::new();
    let mut emitted_spans = HashSet::new();
    for local in definitions(tcx) {
        let Some(found) = key(tcx, local.to_def_id()) else {
            continue;
        };
        if !reported.contains(found.as_str()) {
            continue;
        }
        let decl = &decls[&found];
        let needed = &outcome.finals[&found];
        let Some(vis_span) = vis_span(tcx, local) else {
            continue;
        };
        let coupled: Vec<String> = outcome.coupled.get(&found).cloned().unwrap_or_default();
        findings.push(Finding {
            key: found.clone(),
            name: decl.name.clone(),
            kind: format!("{:?}", decl.kind),
            declared: solve::render(&decl.declared, &decl.module),
            needed: solve::render(needed, &decl.module),
            coupled: coupled.clone(),
        });
        // The leaves of one `use` statement share one visibility, so one finding.
        if !emitted_spans.insert(vis_span) {
            continue;
        }
        let declared = solve::render(&decl.declared, &decl.module);
        let needed_text = solve::render(needed, &decl.module);
        let replacement = solve::written(needed, &decl.module);
        let (span, replacement) = if replacement.is_empty() {
            (extend_over_space(tcx, vis_span), replacement)
        } else {
            (vis_span, replacement)
        };
        let names = coupled
            .iter()
            .filter_map(|other| decls.get(other))
            .map(|other| format!("`{}`", other.name))
            .collect::<Vec<_>>()
            .join(", ");
        let name = decl.name.clone();
        let reason = match &needed {
            None => "it is used from another crate of the workspace".to_owned(),
            Some(path) if path == &decl.module => {
                "no code outside its own module uses it".to_owned()
            }
            Some(_) => "every use of it is inside that module".to_owned(),
        };
        tcx.emit_node_span_lint(
            OVERSCOPED_VISIBILITY,
            tcx.local_def_id_to_hir_id(local),
            tcx.def_span(local),
            DiagDecorator(move |diag| {
                diag.primary_message(format!(
                    "`{name}` is `{declared}` but its uses need only `{needed_text}`"
                ));
                diag.note(reason);
                if !names.is_empty() {
                    diag.note(format!("narrow it together with {names}"));
                }
                diag.span_suggestion_verbose(
                    span,
                    "narrow the visibility",
                    replacement,
                    Applicability::MaybeIncorrect,
                );
            }),
        );
    }
    let _ = facts::write_if_changed(
        &dir.join("findings").join(format!("{session}.json")),
        &findings,
    );
    let kept: Vec<(&String, &String)> = outcome
        .kept
        .iter()
        .filter(|(key, _)| mine.contains(key.as_str()) && !main_keys.contains(key.as_str()))
        .collect();
    let _ = facts::write_if_changed(&dir.join("kept").join(format!("{session}.json")), &kept);
}

#[derive(Serialize)]
struct Finding {
    key: String,
    name: String,
    kind: String,
    declared: String,
    needed: String,
    coupled: Vec<String>,
}

fn manifests(dir: &Path) -> BTreeMap<String, Manifest> {
    facts::json_files(&dir.join("sessions"))
        .into_iter()
        .filter_map(|path| {
            let stem = path.file_stem().and_then(std::ffi::OsStr::to_str)?;
            let id = stem.to_owned();
            let manifest: Manifest = facts::read(&path)?;
            (manifest.version == facts::VERSION).then_some((id, manifest))
        })
        .collect()
}

fn vis_span(
    tcx: rustc_middle::ty::TyCtxt<'_>,
    local: rustc_hir::def_id::LocalDefId,
) -> Option<Span> {
    let span = match tcx.hir_node_by_def_id(local) {
        hir::Node::Item(item) => item.vis_span,
        hir::Node::NestedUseTree(_) => {
            tcx.hir_item(hir::ItemId {
                owner_id: tcx.local_def_id_to_hir_id(local).owner,
            })
            .vis_span
        }
        hir::Node::ImplItem(item) => item.vis_span()?,
        hir::Node::Field(field) => field.vis_span,
        hir::Node::ForeignItem(item) => item.vis_span,
        _ => return None,
    };
    (!span.is_empty() && !span.from_expansion()).then_some(span)
}

/// The visibility and the space after it, so that removing it leaves no gap.
fn extend_over_space(tcx: rustc_middle::ty::TyCtxt<'_>, span: Span) -> Span {
    let longer = span.with_hi(span.hi() + BytePos(1));
    match tcx.sess.source_map().span_to_snippet(longer) {
        Ok(text) if text.ends_with(' ') => longer,
        _ => span,
    }
}
