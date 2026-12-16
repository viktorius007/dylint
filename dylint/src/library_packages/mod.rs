use crate::{error::warn, opts};
use anyhow::{Context, Result, anyhow, bail, ensure};
use cargo_metadata::{Error, Metadata, MetadataCommand, Package as MetadataPackage, TargetKind};
use cargo_util_schemas::manifest::{StringOrVec, TomlDetailedDependency};
use dylint_internal::{
    CommandExt, cargo, config, env, home, library_path_with_toolchain, library_plain_filename,
    link::copy_library_if_changed,
    rustup::{SanitizeEnvironment, active_toolchain, parse_toolchain},
};
use glob::glob;
use serde::{Deserialize, de::IntoDeserializer};
use std::{
    io::ErrorKind,
    path::{Path, PathBuf, absolute},
    process::Command,
};

#[cfg(feature = "__cargo_cli")]
#[path = "cargo_cli/mod.rs"]
mod impl_;

use impl_::{GlobalContext, PackageId, SourceId, dependency_source_id_and_root, pkg_dir};

type Object = serde_json::Map<String, serde_json::Value>;

#[derive(Clone, Debug)]
pub struct Package {
    /// Directory where the package's libraries are built
    target_directory: PathBuf,
    /// Path to the package's directory
    pub root: PathBuf,
    /// The package's [`PackageId`], which includes the package's name, version, and source id
    pub id: PackageId,
    /// Name of the `cdylib` the package builds
    pub lib_name: String,
    /// Toolchain the package uses
    pub toolchain: String,
}

impl Eq for Package {}

impl PartialEq for Package {
    fn eq(&self, other: &Self) -> bool {
        (&self.root, &self.id, &self.lib_name, &self.toolchain)
            == (&other.root, &other.id, &other.lib_name, &other.toolchain)
    }
}

impl Ord for Package {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (&self.root, &self.id, &self.lib_name, &self.toolchain).cmp(&(
            &other.root,
            &other.id,
            &other.lib_name,
            &other.toolchain,
        ))
    }
}

impl PartialOrd for Package {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Deserialize)]
struct Library {
    pattern: Option<StringOrVec>,
    #[serde(flatten)]
    details: TomlDetailedDependency,
}

pub fn from_opts(opts: &opts::Dylint, metadata: Option<&Metadata>) -> Result<Vec<Package>> {
    let lib_sel = opts.library_selection();

    let metadata = metadata.ok_or_else(|| anyhow!("Could not read cargo metadata"))?;

    let path = if let Some(path) = &lib_sel.path {
        // smoelius: Make `path` absolute so that it is not later considered relative to the
        // workspace root. Also, use `absolute` rather than `canonicalize` because `path` could
        // contain a `glob` pattern (e.g., `*`), i.e., Dylint allows `path` entries to contain
        // `glob` patterns.
        let absolute_path =
            absolute(path).with_context(|| format!("Could not make `{path}` absolute"))?;
        Some(absolute_path.to_string_lossy().to_string())
    } else {
        None
    };

    let toml: toml::map::Map<_, _> = vec![
        to_map_entry("path", path.as_ref()),
        to_map_entry("git", lib_sel.git.as_ref()),
        to_map_entry("branch", lib_sel.branch.as_ref()),
        to_map_entry("tag", lib_sel.tag.as_ref()),
        to_map_entry("rev", lib_sel.rev.as_ref()),
    ]
    .into_iter()
    .flatten()
    .collect();

    let details = TomlDetailedDependency::deserialize(toml.into_deserializer())?;

    #[allow(deprecated)]
    let library = Library {
        details,
        pattern: (lib_sel.pattern.is_some() || !lib_sel.patterns.is_empty()).then(|| {
            StringOrVec(
                lib_sel
                    .pattern
                    .iter()
                    .chain(lib_sel.patterns.iter())
                    .cloned()
                    .collect(),
            )
        }),
    };

    library_packages(opts, metadata, &[library])
}

pub fn from_workspace_metadata(opts: &opts::Dylint, metadata: &Metadata) -> Result<Vec<Package>> {
    if let Some(object) = dylint_metadata(metadata)? {
        library_packages_from_dylint_metadata(opts, metadata, object)
    } else {
        Ok(vec![])
    }
}

pub fn from_dylint_toml(opts: &opts::Dylint, metadata: &Metadata) -> Result<Vec<Package>> {
    let _ = config::try_init_with_metadata(metadata)?;
    if let Some(table) = config::get() {
        library_packages_from_dylint_toml(opts, metadata, table)
    } else {
        Ok(vec![])
    }
}

#[allow(clippy::module_name_repetitions)]
pub fn dylint_metadata(metadata: &Metadata) -> Result<Option<&Object>> {
    if let serde_json::Value::Object(object) = &metadata.workspace_metadata
        && let Some(value) = object.get("dylint")
    {
        if let serde_json::Value::Object(subobject) = value {
            Ok(Some(subobject))
        } else {
            bail!("`dylint` value must be a map")
        }
    } else {
        Ok(None)
    }
}

pub fn cargo_metadata(opts: &opts::Dylint) -> Result<Option<Metadata>> {
    let lib_sel = opts.library_selection();
    if lib_sel.no_metadata {
        return Ok(None);
    }

    let lockfile_args = opts.lockfile_args();
    let require_metadata = lib_sel.manifest_path.is_some() || !lockfile_args.is_empty();
    match crate::metadata_command(lib_sel)
        .other_options(lockfile_args)
        .exec()
    {
        Ok(metadata) => Ok(Some(metadata)),
        Err(err) if require_metadata => Err(err.into()),
        Err(err) => {
            if let Error::CargoMetadata { stderr } = err
                && let Some(line) = stderr.lines().next()
                && !line.starts_with("error: could not find `Cargo.toml`")
            {
                warn(opts, line.strip_prefix("error: ").unwrap_or(line));
            }
            Ok(None)
        }
    }
}

fn to_map_entry(key: &str, value: Option<&String>) -> Option<(String, toml::Value)> {
    value
        .cloned()
        .map(|s| (String::from(key), toml::Value::from(s)))
}

fn library_packages_from_dylint_metadata(
    opts: &opts::Dylint,
    metadata: &Metadata,
    object: &Object,
) -> Result<Vec<Package>> {
    let libraries = object
        .iter()
        .map(|(key, value)| {
            if key == "libraries" {
                let libraries = serde_json::from_value::<Vec<Library>>(value.clone())?;
                library_packages(opts, metadata, &libraries)
            } else {
                bail!("Unknown key `{key}`")
            }
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(libraries.into_iter().flatten().collect())
}

fn library_packages_from_dylint_toml(
    opts: &opts::Dylint,
    metadata: &Metadata,
    table: &toml::Table,
) -> Result<Vec<Package>> {
    let Some(config_metadata) = table
        .get("workspace")
        .and_then(toml::Value::as_table)
        .and_then(|table| table.get("metadata"))
        .and_then(toml::Value::as_table)
        .and_then(|table| table.get("dylint"))
    else {
        return Ok(Vec::new());
    };

    let Some(table) = config_metadata.as_table() else {
        bail!("`dylint` value must be a table");
    };

    let libraries = table
        .iter()
        .map(|(key, value)| {
            if key == "libraries" {
                let libraries = Vec::<Library>::deserialize(value.clone().into_deserializer())?;
                library_packages(opts, metadata, &libraries)
            } else {
                bail!("Unknown key `{key}`")
            }
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(libraries.into_iter().flatten().collect())
}

fn library_packages(
    opts: &opts::Dylint,
    metadata: &Metadata,
    libraries: &[Library],
) -> Result<Vec<Package>> {
    let gctx = GlobalContext::default()?;

    let packages = libraries
        .iter()
        .map(|library| library_package(opts, metadata, &gctx, library))
        .collect::<Result<Vec<_>>>()
        .with_context(|| "Could not build metadata entries")?;

    Ok(packages.into_iter().flatten().collect())
}

fn library_package(
    opts: &opts::Dylint,
    metadata: &Metadata,
    gctx: &GlobalContext,
    library: &Library,
) -> Result<Vec<Package>> {
    let details = toml_detailed_dependency(library)?;

    // smoelius: The dependency root cannot be canonicalized here. It could contain a `glob` pattern
    // (e.g., `*`), because Dylint allows `path` entries to contain `glob` patterns.
    let (source_id, dependency_root) =
        dependency_source_id_and_root(opts, metadata, gctx, details)?;

    let patterns = if let Some(StringOrVec(patterns)) = &library.pattern {
        patterns.clone()
    } else {
        vec![String::new()]
    };

    let mut paths = Vec::new();
    for pattern in patterns {
        let results = glob(&dependency_root.join(&pattern).to_string_lossy())?;

        let mut matched = false;
        for result in results {
            let path = result?;

            // smoelius: Because `dependency_root` might not be absolute, `path` might not be
            // absolute. So `path` must be normalized.
            let path_buf = cargo_util::paths::normalize_path(&path);

            // smoelius: If `library.pattern` is set, verify the `path` that it matched is in
            // `dependency_root`.
            //
            // Note that even if `library.pattern` is not set, the current loop must still be
            // traversed. Recall, `dependency_root` could be a `glob` pattern. In such a
            // case, the paths that it matches must be pushed onto `paths`.
            if library.pattern.is_some() {
                // smoelius: Use `cargo_util::paths::normalize_path` instead of `canonicalize`
                // so as not to "taint" the path with a path prefix on Windows.
                //
                // This problem keeps coming up. For example, it recently came up in:
                // https://github.com/trailofbits/dylint/pull/944
                let dependency_root = cargo_util::paths::normalize_path(&dependency_root);
                ensure!(
                    path_buf.starts_with(&dependency_root),
                    "Pattern `{pattern}` could refer to `{}`, which is outside of `{}`",
                    path_buf.to_string_lossy(),
                    dependency_root.to_string_lossy()
                );
            }

            paths.push(path_buf);
            matched = true;
        }

        if !matched {
            if library.pattern.is_some() {
                bail!("No paths matched `{pattern}`");
            }
            bail!(
                "No library packages found in `{}`",
                dependency_root.display()
            );
        }
    }

    // smoelius: Collecting the package ids before building reveals missing/unparsable `Cargo.toml`
    // files sooner.

    // smoelius: Why are we doing this complicated dance at all? Because we want to leverage Cargo's
    // download cache. But we also want to support git repositories with libraries that use
    // different compiler versions. And we have to work around the fact that "all projects within a
    // workspace are intended to be built with the same version of the compiler"
    // (https://github.com/rust-lang/rustup/issues/1399#issuecomment-383376082).

    // smoelius: Experiments suggest that a considerable amount of Dylint's start up time is spent
    // in the following loop, and a considerable (though not necessarily dominant) fraction of that
    // is spent in `active_toolchain`.
    let mut packages = Vec::new();
    for path in paths {
        if !path.is_dir() {
            continue;
        }
        // smoelius: Canonicalize `path` before calling `package_with_root`, which will compare
        // `path` to package paths in Cargo metadata. Cargo may resolve symlinks (e.g., `/var` to
        // `/private/var` on macOS), so an uncanonicalized path could cause its package to be
        // skipped.
        let path = dunce::canonicalize(&path)
            .with_context(|| format!("Could not canonicalize `{}`", path.display()))?;
        // smoelius: Ignore subdirectories that do not contain packages.
        let package = match package_with_root(&path) {
            Ok(package) => package,
            Err(error) => {
                warn(opts, &error.to_string());
                continue;
            }
        };
        // smoelius: When `__cargo_cli` is enabled, `source_id`'s type is `String`.
        #[allow(clippy::clone_on_copy)]
        let package_id = package_id(&package, source_id.clone());
        let lib_name = package_library_name(&package)?;
        let toolchain = active_toolchain(&path)?;
        let target_directory = library_package_target_directory(
            metadata,
            &package,
            &toolchain,
            &path,
            details.git.as_deref(),
        )?;
        packages.push(Package {
            target_directory,
            root: path,
            id: package_id,
            lib_name,
            toolchain,
        });
    }

    Ok(packages)
}

fn toml_detailed_dependency(library: &Library) -> Result<&TomlDetailedDependency> {
    let mut unused_keys = library
        .details
        ._unused_keys
        .keys()
        .cloned()
        .collect::<Vec<_>>();

    #[allow(clippy::format_collect)]
    if !unused_keys.is_empty() {
        unused_keys.sort_unstable();
        bail!(
            "Unknown library keys:{}",
            unused_keys
                .iter()
                .map(|name| format!("\n    {name}"))
                .collect::<String>()
        );
    }

    Ok(&library.details)
}

fn package_with_root(package_root: &Path) -> Result<MetadataPackage> {
    // smoelius: For the long term, we should investigate having a "cache" that maps paths to
    // `cargo_metadata::Metadata`.
    // smoelius: Both `cargo_path` and `sanitize_environment` must be called. Without the call to
    // `cargo_path`, `cargo_metadata` will use `$CARGO`. Without the call to `sanitize_environment`,
    // `CARGO`, etc. will be set and the `rustup` proxy will invoke the wrong `cargo`.
    let metadata = MetadataCommand::new()
        .cargo_path("cargo")
        .sanitize_environment()
        .current_dir(package_root)
        .no_deps()
        .exec()?;

    cargo::package_with_root(&metadata, package_root)
}

fn package_id(package: &MetadataPackage, source_id: SourceId) -> PackageId {
    PackageId::new(
        #[allow(clippy::useless_conversion)]
        package.name.to_string().into(),
        package.version.clone(),
        source_id,
    )
}

pub fn package_library_name(package: &MetadataPackage) -> Result<String> {
    package
        .targets
        .iter()
        .find_map(|target| {
            if target.kind.iter().any(|kind| kind == &TargetKind::CDyLib) {
                Some(target.name.clone())
            } else {
                None
            }
        })
        .ok_or_else(|| {
            anyhow!(
                "Could not find `cdylib` target for package `{}`",
                package.id
            )
        })
}

/// Returns the Cargo target directory for a library package in the workspace being linted.
pub fn library_package_target_directory(
    metadata: &Metadata,
    package: &MetadataPackage,
    toolchain: &str,
    package_root: &Path,
    git: Option<&str>,
) -> Result<PathBuf> {
    let dylint_libraries_dir = if let Some(path) = std::env::var_os(env::DYLINT_LIBRARIES_DIR) {
        let path = home::expand_leading_tilde(&PathBuf::from(path))?;
        ensure!(
            path.is_absolute(),
            "DYLINT_LIBRARIES_DIR contains `{}`, which is not absolute",
            path.display()
        );
        path
    } else {
        metadata
            .target_directory
            .join("dylint/libraries")
            .into_std_path_buf()
    };
    library_package_target_directory_inner(
        &dylint_libraries_dir,
        package,
        toolchain,
        package_root,
        git,
    )
}

pub fn library_package_target_directory_inner(
    libraries_dir: impl AsRef<Path>,
    package: &MetadataPackage,
    toolchain: &str,
    package_root: impl AsRef<Path>,
    git: Option<&str>,
) -> Result<PathBuf> {
    let pkg_dir = pkg_dir(
        package.name.as_str(),
        &package.version,
        toolchain,
        package_root,
        git,
    )?;
    Ok(libraries_dir.as_ref().join(pkg_dir))
}

pub fn build_library(opts: &opts::Dylint, package: &Package) -> Result<PathBuf> {
    let path = package.library_path_with_toolchain();

    if !opts.library_selection().no_build {
        // smoelius: Clear `RUSTFLAGS` so that changes to it do not cause workspace metadata entries
        // to be rebuilt.
        let mut command =
            cargo::build(&format!("workspace metadata entry `{}`", package.id.name()))
                .quiet(opts.quiet)
                .build();
        command
            .sanitize_environment()
            .env_remove(env::RUSTFLAGS)
            .current_dir(&package.root)
            .args(["--release", "--target-dir"])
            .arg(&package.target_directory);
        let cargo_home = home::cargo_home().and_then(|home| dunce::canonicalize(home).ok());
        let cached_source = |path: &Path| {
            cargo_home.as_ref().is_some_and(|home| {
                path.starts_with(home.join("git/checkouts"))
                    || path.starts_with(home.join("registry/src"))
            })
        };
        let lock_directory = if package.id.is_git() || cached_source(&package.root) {
            // Cargo resolves build-dir independently of --target-dir. Ask Cargo to resolve
            // its configuration in the checkout, using the same target as the build so its
            // default build directory already includes the Git revision.
            let metadata = MetadataCommand::new()
                .cargo_path("cargo")
                .sanitize_environment()
                .current_dir(&package.root)
                .env(env::CARGO_TARGET_DIR, &package.target_directory)
                .no_deps()
                .exec()?;
            if let Some(directory) = metadata
                .build_directory
                .filter(|directory| *directory != metadata.target_directory)
            {
                let package_dir = package
                    .target_directory
                    .file_name()
                    .context("Library target directory has no name")?;
                let directory = directory.into_std_path_buf();
                let normalized =
                    dunce::canonicalize(&directory).unwrap_or_else(|_| directory.clone());
                let build_directory = if cached_source(&normalized) {
                    package.target_directory.clone()
                } else {
                    directory.join(package_dir)
                };
                command.env(env::CARGO_BUILD_BUILD_DIR, build_directory);
            }
            library_build_lockfile(
                &mut command,
                &package.root,
                metadata.workspace_root.as_std_path(),
            )?
        } else {
            None
        };
        let filename = library_plain_filename(&package.lib_name);
        let manifest = package.root.join("Cargo.toml");
        let host = parse_toolchain(&package.toolchain).map(|(_, target)| target);
        let plain_path = cargo::artifact_path(
            cargo::build_artifacts(&mut command, opts.quiet)?
                .into_iter()
                .filter(|artifact| {
                    artifact.manifest_path == manifest && artifact.target.name == package.lib_name
                })
                .flat_map(|artifact| artifact.filenames)
                .filter(|filename_path| filename_path.file_name() == Some(&filename))
                .map(PathBuf::from),
            host.as_deref(),
            &package.lib_name,
        )?;
        drop(lock_directory);
        copy_library_if_changed(&plain_path, &path)?;
    }

    dunce::canonicalize(&path)
        .with_context(|| format!("Could not canonicalize `{}`", path.display()))
}

fn library_build_lockfile(
    command: &mut Command,
    package_root: &Path,
    workspace_root: &Path,
) -> Result<Option<tempfile::TempDir>> {
    let output = Command::new("cargo")
        .sanitize_environment()
        .current_dir(package_root)
        .arg("--version")
        .logged_output(true)?;
    let version = std::str::from_utf8(&output.stdout)?
        .split_ascii_whitespace()
        .nth(1)
        .context("Cargo did not report a version")?;
    if semver::Version::parse(version)? < semver::Version::new(1, 97, 0) {
        command.arg("--locked");
        return Ok(None);
    }

    let directory = tempfile::tempdir()?;
    let lockfile = directory.path().join("Cargo.lock");
    let source = workspace_root.join("Cargo.lock");
    match std::fs::read_to_string(&source) {
        Ok(contents) => fs_extra::file::write_all(&lockfile, &contents)?,
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => {
            return Err(error).with_context(|| format!("Could not read `{}`", source.display()));
        }
    }
    command.env(env::CARGO_RESOLVER_LOCKFILE_PATH, lockfile);
    Ok(Some(directory))
}

impl Package {
    pub fn library_path_with_toolchain(&self) -> PathBuf {
        library_path_with_toolchain(
            &self.target_directory,
            "release",
            &self.lib_name,
            &self.toolchain,
        )
    }
}

// smoelius: `pkg_dir` and `target_short_hash` are based on functions with the same names in
// https://github.com/rust-lang/cargo/blob/master/src/cargo/core/compiler/context/compilation_files.rs

#[cfg(any())]
mod disabled {
    fn pkg_dir(package_root: &Path, pkg_id: PackageId) -> String {
        let name = pkg_id.name();
        format!("{}-{}", name, target_short_hash(package_root, pkg_id))
    }

    const METADATA_VERSION: u8 = 2;

    fn target_short_hash(package_root: &Path, pkg_id: PackageId) -> String {
        // smoelius: For now, the package root is the workspace root.
        let hashable = pkg_id.stable_hash(package_root);
        cargo::util::short_hash(&(METADATA_VERSION, hashable))
    }
}
