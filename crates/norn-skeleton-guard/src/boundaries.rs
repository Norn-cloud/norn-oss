use serde::Serialize;

use crate::Ring;

mod registry;

pub(crate) const SOURCE: &str = "crates/norn-skeleton-guard/src/boundaries/registry.rs";

#[derive(Serialize)]
pub(crate) struct Boundary {
    pub(crate) name: &'static str,
    pub(crate) ring: Ring,
    pub(crate) allowed_norn: &'static [&'static str],
    pub(crate) dev_only_norn: &'static [&'static str],
    pub(crate) third_party: &'static [&'static str],
}

#[derive(Serialize)]
pub(crate) struct Surface {
    pub(crate) path: &'static str,
    imports: &'static [&'static str],
    definitions_io: bool,
    dependency_pins: &'static str,
}

#[derive(Serialize)]
pub(crate) struct Registry {
    crates: &'static [Boundary],
    surfaces: &'static [Surface],
}

pub(crate) const REGISTRY: Registry = Registry {
    crates: registry::CRATES,
    surfaces: registry::SURFACES,
};

pub(crate) fn all() -> &'static [Boundary] {
    registry::CRATES
}

pub(crate) fn get(name: &str) -> Option<&'static Boundary> {
    registry::CRATES
        .iter()
        .find(|boundary| boundary.name == name)
}

pub(crate) fn surface(path: &str) -> bool {
    registry::SURFACES
        .iter()
        .any(|surface| surface.path == path)
}
