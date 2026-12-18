use std::{fs::read_to_string, path::PathBuf, sync::OnceLock};
use thiserror::Error as ThisError;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, ThisError)]
pub struct Error {
    inner: Inner,
}

impl Error {
    #[must_use]
    pub const fn other(value: String) -> Self {
        Self {
            inner: Inner::Other(value),
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", self.inner)
    }
}

impl<T> From<T> for Error
where
    Inner: From<T>,
{
    fn from(value: T) -> Self {
        Self {
            inner: Inner::from(value),
        }
    }
}

#[derive(Debug, ThisError)]
enum Inner {
    #[error("cargo metadata error: {0}")]
    CargoMetadata(#[from] cargo_metadata::Error),
    #[error("io error: {0}: {1}")]
    Io(String, std::io::Error),
    #[error("toml error: {0}")]
    Toml(#[from] toml::de::Error),
    #[error("{0}")]
    Other(String),
}

struct Config {
    text: String,
    table: toml::Table,
}

static CONFIG: OnceLock<Config> = OnceLock::new();

pub fn get() -> Option<&'static toml::Table> {
    CONFIG.get().map(|config| &config.table)
}

/// Returns the text the configuration was initialized from.
pub fn text() -> Option<&'static str> {
    CONFIG.get().map(|config| config.text.as_str())
}

// rirze: Return the configuration file's path so `dylint_linting` can load it into rustc's source
// map to track changes.
//
// The configuration is `DYLINT_TOML` if set, otherwise the workspace's `dylint.toml`, if any.
pub fn try_init_with_metadata(metadata: &cargo_metadata::Metadata) -> Result<Option<PathBuf>> {
    if CONFIG.get().is_some() {
        return Ok(None);
    }

    if let Ok(value) = std::env::var(crate::env::DYLINT_TOML) {
        init_from_string(&value)?;
        return Ok(None);
    }

    let cargo_metadata::Metadata { workspace_root, .. } = metadata;

    let dylint_toml = workspace_root.join("dylint.toml");

    if !dylint_toml
        .try_exists()
        .map_err(|error| Inner::Io(format!("`try_exists` failed for {dylint_toml:?}"), error))?
    {
        return Ok(None);
    }

    let value = read_to_string(&dylint_toml).map_err(|error| {
        Inner::Io(
            format!("`read_to_string` failed for {dylint_toml:?}"),
            error,
        )
    })?;

    init_from_string(&value)?;

    Ok(Some(dylint_toml.into_std_path_buf()))
}

pub fn init_from_string(s: &str) -> Result<()> {
    assert!(CONFIG.get().is_none());

    let toml: toml::Value = toml::from_str(s)?;

    let table = toml
        .as_table()
        .cloned()
        .ok_or_else(|| Inner::Other("Value is not a table".into()))?;

    // smoelius: Rewrite this function (`init_from_string`) and eliminate the next `expect` once
    // `get_or_try_init` stabilizes: https://github.com/rust-lang/rust/issues/109737
    CONFIG
        .set(Config {
            text: s.to_owned(),
            table,
        })
        .unwrap_or_else(|_| panic!("`CONFIG` was determined to be unset above"));

    Ok(())
}
