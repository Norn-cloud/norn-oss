pub use norn_api::*;

#[must_use]
pub const fn fixtures_enabled() -> bool {
    cfg!(feature = "fixtures")
}
