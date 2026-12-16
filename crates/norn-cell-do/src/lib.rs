#![doc = " Compatibility re-export shim over the unified [`norn_api`] cell runtime."]
#![doc = ""]
#![doc = " All host dispatch, policy evaluation, principal resolution, and HTTP"]
#![doc = " serving now live in [`norn_api`]. This crate remains as a zero-overhead"]
#![doc = " compatibility facade until crate consolidation removes the package."]

pub use norn_api::*;

#[doc = " Whether this build accepts fixture principals (`fixtures` feature)."]
#[must_use]
pub const fn fixtures_enabled() -> bool {
    cfg!(feature = "fixtures")
}
