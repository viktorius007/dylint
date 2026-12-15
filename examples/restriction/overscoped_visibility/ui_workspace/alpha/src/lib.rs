//! The declaring crate. Each item states what the lint must conclude about it. The crate's
//! documentation names [`rooted::shown`].

/// Used by `beta`: stays `pub`. See [`linked`].
pub fn api() -> u32 {
    helper();
    inner::deep();
    linked();
    m::local_only();
    rooted::shown();
    generic::takes(|| ());
    generic::plain();
    let _ = Hidden;
    S.clone().id() + make().0 + Config::new().local_field + build_local().a
}

/// Used only in this module: `pub` -> private.
pub fn helper() {}

/// Named by the documentation of `api`, which `beta` uses: stays `pub`
/// (`rustdoc::private_intra_doc_links`).
pub fn linked() {}

/// Used by nothing: narrowing it would make `dead_code` report it, so it stays `pub`.
pub fn unused_anywhere() {}

/// Used only by this crate's integration test: stays `pub`.
pub fn tested_by_integration() {}

/// Used from the crate root only: `pub` -> private. Its items narrow with it.
pub mod inner {
    /// Used from the crate root: `pub` -> `pub(crate)`.
    pub fn deep() {}

    /// Re-exported at the root, where `beta` uses it: stays `pub`.
    pub fn reexported() {}
}

pub use inner::reexported;

mod grouped {
    pub fn first_reexport() {}
    pub fn second_reexport() {}
}

// Both names are used by beta and share one visibility.
pub use grouped::{first_reexport, second_reexport};

mod sealed {
    /// Bounds the exported `Port`: stays `pub` (`private_bounds`).
    #[allow(unnameable_types, reason = "the sealed-trait pattern")]
    pub trait Sealed {}
}

/// Used by `beta`: stays `pub`.
pub trait Port: sealed::Sealed {
    /// Never called.
    fn hidden(&self) -> Hidden;
}

/// Constructed only here, but returned by a method of the exported `Port`: stays `pub`
/// (`private_interfaces`).
pub struct Hidden;

/// Returned by `make`, which `beta` calls: stays `pub` (`private_interfaces`).
pub struct Thing(pub u32);

/// Used by `beta`: stays `pub`.
pub fn make() -> Thing {
    Thing(1)
}

#[derive(Clone)]
pub struct S;

impl S {
    /// `Clone::clone` applies to `S`, so this keeps its visibility.
    pub fn clone(&self) -> Self {
        Self
    }

    /// Used only in this module: `pub` -> private.
    pub fn id(&self) -> u32 {
        0
    }
}

/// Used by `beta`: stays `pub`.
pub struct Config {
    /// Read by `beta`: stays `pub`.
    pub used_field: u32,
    /// Read only here, but `partial_pub_fields` ties it to `used_field`: stays `pub`.
    pub local_field: u32,
}

impl Config {
    /// Used by `beta`: stays `pub`.
    pub fn new() -> Self {
        Self {
            used_field: 0,
            local_field: 0,
        }
    }
}

/// Used only in this module: `pub` -> private, and so is its field.
pub struct Local {
    /// `pub` -> private.
    pub a: u32,
}

fn build_local() -> Local {
    Local { a: 0 }
}

pub(crate) mod m {
    /// Used from the crate root: stays `pub(crate)`.
    pub(crate) fn local_only() {
        sub::leaf();
    }

    /// Used only from `m`: `pub(crate)` -> private.
    pub(crate) mod sub {
        /// Used only from `m`: `pub(crate)` -> `pub(super)`.
        pub(crate) fn leaf() {}
    }
}

/// Named, with its item, by the crate documentation: stays `pub`.
pub mod rooted {
    /// Named by the crate documentation: stays `pub` (`rustdoc::private_intra_doc_links`).
    pub fn shown() {}
}

/// Kept `pub` for `takes`, which must stay exported.
#[expect(
    clippy::impl_trait_in_params,
    reason = "an exported function with an `impl` parameter"
)]
pub mod generic {
    /// Narrowing it would leave the `#[expect]` around it unfulfilled: stays `pub`.
    pub fn takes(_: impl Fn()) {}

    /// The `#[expect]` names a lint that cannot fire on it: `pub` -> `pub(crate)`.
    pub fn plain() {}
}
