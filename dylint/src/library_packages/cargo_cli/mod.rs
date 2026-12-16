//! Uses Cargo to fetch Git dependencies, then reads its Git database to locate the
//! selected checkout. Cargo loads the Git source before it looks for the
//! probe's randomly named dependency.

use crate::opts;
use anyhow::{Context, Result, anyhow, bail, ensure};
use cargo_metadata::Metadata;
use cargo_util_schemas::manifest::TomlDetailedDependency;
use dylint_internal::{CommandExt, cargo, env, home::cargo_home};
use semver::Version;
use serde::Serialize;
use std::{
    fs::{create_dir, read_dir, write},
    path::{Path, PathBuf},
};
use tempfile::tempdir;
use url::Url;

mod util;
use util::{CanonicalUrl, short_hash};

const PKG_DIR_SCHEMA_VERSION: u8 = 0;

pub struct GlobalContext;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct PackageId {
    name: String,
    version: Version,
    source_id: String,
}

pub type SourceId = String;

impl GlobalContext {
    #[allow(clippy::unnecessary_wraps)]
    pub const fn default() -> Result<Self> {
        Ok(Self)
    }
}

impl PackageId {
    #[allow(clippy::unnecessary_wraps)]
    pub const fn new(name: String, version: Version, source_id: SourceId) -> Self {
        Self {
            name,
            version,
            source_id,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub(super) const fn is_git(&self) -> bool {
        !self.source_id.is_empty()
    }
}

pub fn pkg_dir(
    name: &str,
    version: &Version,
    toolchain: &str,
    root: impl AsRef<Path>,
    git: Option<&str>,
) -> Result<String> {
    let root = root.as_ref();
    let root = dunce::canonicalize(root)
        .with_context(|| format!("Could not canonicalize `{}`", root.display()))?;
    let (url, revision, path) = if let Some(url) = git {
        let url = Url::parse(url)?;
        let url = CanonicalUrl::new(&url)?;
        let repository = git2::Repository::discover(&root)?;
        let workdir = repository
            .workdir()
            .ok_or_else(|| anyhow!("Could not find Git working directory"))?;
        let workdir = dunce::canonicalize(workdir)
            .with_context(|| format!("Could not canonicalize `{}`", workdir.display()))?;
        let relative_path = root.strip_prefix(workdir)?;
        let relative_path = relative_path.to_path_buf();
        let head = repository.head()?;
        let commit = head.peel_to_commit()?;
        let revision = commit.id().to_string();
        (Some(url), Some(revision), relative_path)
    } else {
        (None, None, root)
    };
    let hash = short_hash(&(
        PKG_DIR_SCHEMA_VERSION,
        name,
        version,
        toolchain,
        url,
        revision,
        path,
    ));
    Ok(format!("{name}-{hash}"))
}

pub fn dependency_source_id_and_root(
    _opts: &opts::Dylint,
    metadata: &Metadata,
    _gctx: &GlobalContext,
    details: &TomlDetailedDependency,
) -> Result<(SourceId, PathBuf)> {
    if let Some(url) = &details.git {
        ensure!(
            details.path.is_none(),
            "A dependency cannot have both git and path entries"
        );
        let source_id = git_source_id(url, details)?;
        let root = git_dependency_root(url, details)?;
        Ok((source_id, root))
    } else if let Some(path) = &details.path {
        let source_id = String::new();
        let root = metadata
            .workspace_root
            .join(path)
            .as_std_path()
            .to_path_buf();
        Ok((source_id, root))
    } else {
        bail!("Only git and path entries are supported")
    }
}

fn git_source_id(url: &str, details: &TomlDetailedDependency) -> Result<String> {
    #[derive(Serialize)]
    struct GitReference<'a> {
        url: &'a str,
        branch: Option<&'a str>,
        tag: Option<&'a str>,
        rev: Option<&'a str>,
    }
    let json = serde_json::to_string(&GitReference {
        url,
        branch: details.branch.as_deref(),
        tag: details.tag.as_deref(),
        rev: details.rev.as_deref(),
    })?;
    Ok(json)
}

fn git_dependency_root(url: &str, details: &TomlDetailedDependency) -> Result<PathBuf> {
    let package = tempdir().context("Could not create temporary directory")?;
    let name = package
        .path()
        .file_name()
        .context("Could not get temporary directory name")?
        .to_string_lossy();
    let dependency = format!("dylint-git-probe-{}", name.trim_start_matches('.'));
    create_dummy_package(package.path(), &dependency, details)?;
    let output = cargo_fetch(package.path())?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    ensure!(
        output.status.success()
            || stderr.contains(&format!("no matching package named `{dependency}` found")),
        "Fetching Git source failed:\n{stderr}"
    );

    let cargo_home = cargo_home().context("Could not determine `CARGO_HOME`")?;
    let ident = ident(url)?;
    let database = git2::Repository::open_bare(cargo_home.join("git/db").join(&ident))?;
    // Cargo stores named branches, tags and the default branch as remote refs.
    let reference = if let Some(branch) = &details.branch {
        format!("refs/remotes/origin/{branch}")
    } else if let Some(tag) = &details.tag {
        format!("refs/remotes/origin/tags/{tag}")
    } else if let Some(revision) = &details.rev {
        revision.clone()
    } else {
        "refs/remotes/origin/HEAD".to_owned()
    };
    let revision = database.revparse_single(&reference)?.peel_to_commit()?.id();
    let hex = revision.to_string();
    let checkouts = cargo_home.join("git/checkouts").join(ident);
    for entry in read_dir(&checkouts)? {
        let entry = entry?;
        let path = entry.path();
        if hex.starts_with(&*entry.file_name().to_string_lossy())
            && path.join(".cargo-ok").is_file()
            && git2::Repository::open(&path)?.head()?.target() == Some(revision)
        {
            return Ok(path);
        }
    }
    bail!("Could not find Cargo's checkout of `{url}` at {revision}")
}

fn create_dummy_package(
    path: &Path,
    dependency: &str,
    details: &TomlDetailedDependency,
) -> Result<()> {
    let manifest_contents = manifest_contents(dependency, details)?;
    let manifest_path = path.join("Cargo.toml");
    write(&manifest_path, manifest_contents)
        .with_context(|| format!("Could not write to `{}`", manifest_path.display()))?;

    let src_path = path.join("src");

    create_dir(&src_path).with_context(|| format!("Could not create `{}`", src_path.display()))?;

    let main_rs_path = src_path.join("main.rs");
    write(&main_rs_path, "fn main() {}")
        .with_context(|| format!("Could not write to `{}`", main_rs_path.display()))?;

    Ok(())
}

fn manifest_contents(dependency: &str, details: &TomlDetailedDependency) -> Result<String> {
    let details = toml::to_string(details)?;

    Ok(format!(
        r#"
[package]
name = "dummy-package"
version = "0.1.0"
edition = "2024"
publish = false

[workspace]

[dependencies.{dependency}]
{details}
"#
    ))
}

// smoelius: `ident` is based on the function of the same name at:
// https://github.com/rust-lang/cargo/blob/1a498b6c1c119a79d677553862bffae96b97ad7f/src/cargo/sources/git/source.rs#L136-L147
#[allow(clippy::manual_next_back)]
fn ident(url: &str) -> Result<String> {
    let url = Url::parse(url)?;

    let canonical_url = CanonicalUrl::new(&url)?;

    let ident = canonical_url
        .raw_canonicalized_url()
        .path_segments()
        .and_then(|s| s.rev().next())
        .unwrap_or("");

    let ident = if ident.is_empty() { "_empty" } else { ident };

    Ok(format!("{ident}-{}", short_hash(&canonical_url)))
}

fn cargo_fetch(path: &Path) -> Result<std::process::Output> {
    cargo::fetch("dummy package")
        .quiet(cargo::Quiet::MESSAGE)
        .stable(true)
        .build()
        .env(env::CARGO_RESOLVER_LOCKFILE_PATH, path.join("Cargo.lock"))
        .args([
            "--manifest-path",
            &path.join("Cargo.toml").to_string_lossy(),
        ])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .logged_output(false)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn local_pkg_dir_depends_version_toolchain_and_path_but_not_contents() {
        let first = tempdir().unwrap();
        let second = tempdir().unwrap();
        let version_010 = Version::new(0, 1, 0);
        let version_020 = Version::new(0, 2, 0);
        let dir = pkg_dir("library", &version_010, "toolchain-a", &first, None).unwrap();
        assert!(dir.starts_with("library-"));
        assert_ne!(
            dir,
            pkg_dir("library", &version_020, "toolchain-a", &first, None).unwrap()
        );
        assert_ne!(
            dir,
            pkg_dir("library", &version_010, "toolchain-b", &first, None).unwrap()
        );
        assert_ne!(
            dir,
            pkg_dir("library", &version_010, "toolchain-a", &second, None).unwrap()
        );

        write(first.path().join("source"), "changed source").unwrap();
        assert_eq!(
            dir,
            pkg_dir("library", &version_010, "toolchain-a", &first, None).unwrap()
        );

        #[cfg(unix)]
        {
            let alias = second.path().join("alias");
            std::os::unix::fs::symlink(&first, &alias).unwrap();
            assert_eq!(
                dir,
                pkg_dir("library", &version_010, "toolchain-a", &alias, None).unwrap()
            );
        }
    }
}
