use anyhow::Result;
use std::path::PathBuf;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct MaybeLibrary {
    inner: Inner,
}

impl MaybeLibrary {
    pub fn path(&self) -> PathBuf {
        self.inner.path()
    }

    /// Builds the libraries that are packages and returns every library's path, in the order
    /// given.
    #[cfg_attr(not(__library_packages), allow(clippy::unnecessary_wraps))]
    pub fn build_all(opts: &crate::opts::Dylint, libraries: &[&Self]) -> Result<Vec<PathBuf>> {
        #[cfg(__library_packages)]
        {
            let packages = libraries
                .iter()
                .filter_map(|library| match &library.inner {
                    Inner::Package(package) => Some(&**package),
                    Inner::Path(_) => None,
                })
                .collect::<Vec<_>>();
            let mut built = crate::library_packages::build_libraries(opts, &packages)?.into_iter();
            libraries
                .iter()
                .map(|library| match &library.inner {
                    Inner::Path(path) => Ok(path.clone()),
                    Inner::Package(_) => built
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("A library package was not built")),
                })
                .collect()
        }
        #[cfg(not(__library_packages))]
        {
            let _ = opts;
            Ok(libraries.iter().map(|library| library.path()).collect())
        }
    }
}

impl From<PathBuf> for MaybeLibrary {
    fn from(path: PathBuf) -> Self {
        Self {
            inner: Inner::Path(path),
        }
    }
}

#[cfg(__library_packages)]
impl From<crate::library_packages::Package> for MaybeLibrary {
    fn from(package: crate::library_packages::Package) -> Self {
        Self {
            inner: Inner::Package(Box::new(package)),
        }
    }
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Inner {
    Path(PathBuf),

    #[cfg(__library_packages)]
    Package(Box<crate::library_packages::Package>),
}

impl Inner {
    pub fn path(&self) -> PathBuf {
        match self {
            Self::Path(path) => path.clone(),

            #[cfg(__library_packages)]
            Self::Package(package) => package.library_path_with_toolchain(),
        }
    }
}
