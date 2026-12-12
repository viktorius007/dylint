//! What one rustc session leaves on disk for the others, and the checks that decide whether a
//! report may trust it.
//!
//! Layout under the facts directory, one file per session in each folder (a session is one
//! rustc invocation: a library, its `cfg(test)` build, a binary, a test target, a build script):
//!
//! - `sessions/<session>.json`: [`Manifest`]: which target and mode, the features it was built
//!   with, and the hash of every workspace source file it read.
//! - `uses/<crate>/<session>.json`: [`UseFact`]s of declarations of `<crate>`, made by this
//!   session. A report for `<crate>` reads only its own folder.
//! - `crate/<session>.json`: [`CrateFacts`]: the session's own declarations, constraints between
//!   them, and its dead-code graph.
//! - `names/<session>.json`: [`Names`]: what rustdoc resolves by name: intra-doc links, doctest
//!   paths, and trait methods that an inherent method may shadow.

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

/// Bumped whenever a field changes meaning, so that facts from an older build of the lint are
/// treated as missing.
pub const VERSION: u32 = 1;

/// A module path from the crate root, e.g. `["port", "sealed"]`. The root is `[]`.
pub type ModPath = Vec<String>;

/// A scope a declaration is visible in: `None` is `pub`, `Some(m)` is `pub(in m)`.
pub type Scope = Option<ModPath>;

#[derive(Serialize, Deserialize)]
pub struct Manifest {
    pub version: u32,
    pub crate_name: String,
    /// The crate root, relative to the workspace root.
    pub root: String,
    pub test: bool,
    pub features: Vec<String>,
    /// `(path, hash)` of every workspace source file the session read. `hash` is rustc's
    /// `SourceFileHash` in its display form, `<algorithm>=<hex>`.
    pub files: Vec<(String, String)>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct UseFact {
    pub key: String,
    /// The using module, or `None` when the user is another crate.
    pub from: Option<ModPath>,
}

#[derive(Serialize, Deserialize, Default)]
pub struct CrateFacts {
    pub decls: Vec<Decl>,
    pub edges: Vec<Edge>,
    pub graph: Graph,
}

/// A declaration with a visibility of its own.
#[derive(Serialize, Deserialize, Clone)]
pub struct Decl {
    pub key: String,
    pub kind: Kind,
    pub name: String,
    pub module: ModPath,
    pub declared: Scope,
    /// For a `use` leaf: the key of the statement that carries its one visibility.
    pub stmt: Option<String>,
    /// For a field or an inherent associated item: the key of the type it belongs to.
    pub parent: Option<String>,
    /// The name of the module or type the declaration sits in, for name-based lookups.
    pub parent_name: Option<String>,
    /// Public at the `Reexported` level today: nameable from another crate.
    pub exported: bool,
    /// Why the declaration must keep its written visibility, when it must.
    pub pinned: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Kind {
    Mod,
    Use,
    Struct,
    Union,
    Enum,
    Trait,
    TraitAlias,
    TyAlias,
    ForeignTy,
    Fn,
    Const,
    Static,
    AssocFn,
    AssocConst,
    AssocTy,
    Field,
}

impl Kind {
    pub const fn names_a_type(self) -> bool {
        matches!(
            self,
            Self::Struct
                | Self::Union
                | Self::Enum
                | Self::Trait
                | Self::TraitAlias
                | Self::TyAlias
                | Self::ForeignTy
        )
    }
}

/// `lower` must be at least as visible as `upper`.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Edge {
    pub lower: String,
    pub upper: String,
    pub why: EdgeKind,
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum EdgeKind {
    /// `upper` is a `use` that re-exports `lower` (E0364, E0365).
    Reexport,
    /// `lower` appears in the signature, bounds or field types of `upper` (`private_interfaces`,
    /// `private_bounds`).
    Interface,
    /// An intra-doc link on `upper` names `lower` (`rustdoc::private_intra_doc_links`).
    DocLink,
    /// `upper` is a glob `use` that re-exports `lower`. Not a constraint: a glob drops what it
    /// cannot re-export. Only a path by which `lower` is exported.
    Glob,
    /// `lower` appears in the type-level interface of `upper` as rustc's reachability analysis
    /// sees it (type aliases expanded). Not a constraint: what makes `lower` reachable.
    Reach,
}

/// The dead-code graph of one session, shaped like rustc's `MarkSymbolVisitor`: a node per
/// definition dead-code analysis tracks, an edge from each definition to everything its HIR marks.
#[derive(Serialize, Deserialize, Default)]
pub struct Graph {
    pub modules: Vec<ModPath>,
    pub nodes: Vec<Node>,
    pub edges: Vec<(u32, u32)>,
}

#[expect(
    clippy::struct_excessive_bools,
    reason = "each flag is a separate fact rustc's dead-code pass reads"
)]
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Node {
    pub key: Option<String>,
    /// `dead_code` reports the definition when it is not live.
    pub warned: bool,
    /// A struct or union field: live with its parent when the parent is `repr(C)`.
    pub field: bool,
    /// Index into `Graph::modules`.
    pub module: u32,
    /// 0 private, 1 reachable through `impl Trait` only, 2 reachable, 3 re-exported, 4 direct.
    pub level: u8,
    /// Live whatever the visibilities: the entry point, `#[allow]`/`#[expect]`ed `dead_code`,
    /// lang items, `#[used]`, `#[no_mangle]`, `const _`, `global_asm!`.
    pub seed: bool,
    /// `dead_code` would not report it: the name starts with `_`, or the lint is allowed here.
    pub quiet: bool,
    /// The type or trait a field, variant or associated item belongs to.
    pub parent: Option<u32>,
    /// `#[repr(C)]` or `#[repr(transparent)]`: rustc treats every field as read.
    pub repr_fields_live: bool,
    /// For a trait impl or a trait impl item: live once its trait (item) and self type are.
    pub unsolved: Option<(Option<u32>, Option<u32>)>,
}

#[derive(Serialize, Deserialize, Default)]
pub struct Names {
    pub doc_links: Vec<DocLink>,
    /// Identifier paths that appear in doctests (`a::b`, or a method name after `.`).
    pub doctest: BTreeSet<Vec<String>>,
    /// `(self type key, method name)` for every method of a trait implemented for a workspace
    /// type, defaults included.
    pub trait_methods: BTreeSet<(String, String)>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct DocLink {
    pub segments: Vec<String>,
    /// The crate root of the item whose documentation holds the link.
    pub root: String,
    pub module: ModPath,
    /// The documented declaration, when it has a visibility of its own.
    pub owner: Option<String>,
    /// The documented item has no visibility of its own (the crate root, a trait impl item) and
    /// rustdoc documents it: the link target must stay exported.
    pub public: bool,
}

pub fn session_id(root: &str, test: bool, stable: u64) -> String {
    format!(
        "{}-{}-{stable:016x}",
        sanitize(root),
        if test { "test" } else { "main" }
    )
}

pub fn sanitize(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// Writes `value` only when the file's contents would change, so that an unchanged session
/// does not make every report re-run.
pub fn write_if_changed<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(value).map_err(std::io::Error::other)?;
    if std::fs::read(path).is_ok_and(|old| old == bytes) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, bytes)
}

pub fn read<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = std::fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

pub fn json_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .collect();
    files.sort();
    files
}

/// The facts directory: `OVERSCOPED_VISIBILITY_DIR`, else `overscoped_visibility/<workspace>`
/// under the target directory of the run. The target directory is the nearest ancestor of
/// rustc's output directory that Cargo marked with `CACHEDIR.TAG`; `<workspace>` is a hash of
/// the workspace root, so that workspaces sharing a target directory do not share facts.
pub fn facts_dir(output_dir: Option<&Path>, workspace: &Path) -> Option<PathBuf> {
    if let Ok(dir) = std::env::var(crate::DIR_VAR) {
        return Some(PathBuf::from(dir));
    }
    let output_dir = output_dir?;
    let output_dir = if output_dir.is_absolute() {
        output_dir.to_path_buf()
    } else {
        workspace.join(output_dir)
    };
    let target = output_dir
        .ancestors()
        .find(|dir| dir.join("CACHEDIR.TAG").is_file())?;
    Some(target.join("overscoped_visibility").join(format!(
        "{:016x}",
        fnv(workspace.to_string_lossy().as_bytes())
    )))
}

/// FNV-1a: stable across builds of the lint, unlike `DefaultHasher`.
pub fn fnv(bytes: &[u8]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;
    bytes.iter().fold(OFFSET_BASIS, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(PRIME)
    })
}

pub fn workspace(root: &Path) -> Option<Workspace> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    #[expect(
        clippy::disallowed_methods,
        reason = "a failure means no trusted facts, which the caller reports; nothing to log"
    )]
    let output = std::process::Command::new(cargo)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
        ])
        .current_dir(root)
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let workspace_root = str_field(&metadata, "workspace_root")?;
    let workspace_root = PathBuf::from(workspace_root);
    let mut expected = Vec::new();
    let mut manifests = vec![workspace_root.join("Cargo.toml")];
    let packages = array_field(&metadata, "packages")?;
    for package in packages {
        let manifest_path = str_field(package, "manifest_path")?;
        manifests.push(PathBuf::from(manifest_path));
        let features: Vec<String> = package
            .get("features")
            .and_then(serde_json::Value::as_object)
            .map(|features| features.keys().cloned().collect())
            .unwrap_or_default();
        let targets = array_field(package, "targets")?;
        for target in targets {
            let src_path = str_field(target, "src_path")?;
            let src_path = PathBuf::from(src_path);
            let Ok(relative) = src_path.strip_prefix(&workspace_root) else {
                continue;
            };
            let root = relative.to_string_lossy().into_owned();
            let kinds = array_field(target, "kind")?;
            let kinds: Vec<&str> = kinds.iter().filter_map(serde_json::Value::as_str).collect();
            let tested = target
                .get("test")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let mut push = |test| {
                expected.push(Expected {
                    root: root.clone(),
                    test,
                    features: features.clone(),
                });
            };
            if kinds.contains(&"test") {
                push(Some(true));
            } else if kinds.contains(&"bench") {
                push(None);
            } else if kinds.contains(&"custom-build") {
                push(Some(false));
            } else {
                push(Some(false));
                if tested {
                    push(Some(true));
                }
            }
        }
    }
    Some(Workspace {
        expected,
        manifests,
    })
}

fn str_field<'a>(value: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(serde_json::Value::as_str)
}

/// A target of the workspace and the modes `cargo check --all-targets` compiles it in.
pub struct Expected {
    pub root: String,
    /// `None`: either mode will do.
    pub test: Option<bool>,
    pub features: Vec<String>,
}

/// Every session a complete collect pass produces, from `cargo metadata`, plus the manifests
/// whose change must re-run a report.
pub struct Workspace {
    pub expected: Vec<Expected>,
    pub manifests: Vec<PathBuf>,
}

fn array_field<'a>(value: &'a serde_json::Value, key: &str) -> Option<&'a Vec<serde_json::Value>> {
    value.get(key).and_then(serde_json::Value::as_array)
}

/// The sessions a report may read, or why it must not trust the facts at all.
///
/// A session counts when its target is still in the workspace and every source file it read is
/// unchanged. Every target must have such a session, in each mode `cargo check --all-targets`
/// builds it in, built with every feature of its package. A manifest left behind by an older
/// collect pass of the same target (another `-C metadata`) is ignored when a current one exists.
pub fn trusted(
    root: &Path,
    manifests: &BTreeMap<String, Manifest>,
    workspace: Option<&Workspace>,
) -> Result<BTreeSet<String>, String> {
    let Some(workspace) = workspace else {
        return Err("`cargo metadata` failed, so the set of sessions is unknown".to_owned());
    };
    let mut current: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut fresh = |manifest: &Manifest| {
        manifest.files.iter().all(|(path, hash)| {
            current
                .entry(path.clone())
                .or_insert_with(|| crate::hash_file(&root.join(path), hash))
                .as_deref()
                == Some(hash.as_str())
        })
    };
    let mut trusted = BTreeSet::new();
    for expected in &workspace.expected {
        let candidates: Vec<(&String, &Manifest)> = manifests
            .iter()
            .filter(|(_, manifest)| {
                manifest.root == expected.root
                    && expected.test.is_none_or(|test| test == manifest.test)
            })
            .collect();
        let complete: Vec<(&String, &Manifest)> = candidates
            .iter()
            .copied()
            .filter(|(_, manifest)| {
                expected
                    .features
                    .iter()
                    .all(|feature| manifest.features.contains(feature))
            })
            .collect();
        let mode = match expected.test {
            Some(true) => " (test)",
            Some(false) => "",
            None => " (bench)",
        };
        if complete.is_empty() {
            return Err(format!(
                "no collect facts for `{}`{mode} built with all features",
                expected.root
            ));
        }
        let current_sessions: Vec<&String> = complete
            .iter()
            .filter(|(_, manifest)| fresh(manifest))
            .map(|(id, _)| *id)
            .collect();
        if current_sessions.is_empty() {
            return Err(format!(
                "a source file of `{}`{mode} changed after the collect pass that read it",
                expected.root
            ));
        }
        trusted.extend(current_sessions.into_iter().cloned());
        // A session with fewer features is a subset of a complete one and adds only uses, which
        // can only widen what is needed; it is still read when its sources are unchanged.
        trusted.extend(
            candidates
                .iter()
                .filter(|(_, manifest)| fresh(manifest))
                .map(|(id, _)| (*id).clone()),
        );
    }
    Ok(trusted)
}
