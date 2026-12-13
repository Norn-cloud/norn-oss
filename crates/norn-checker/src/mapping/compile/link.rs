//! Compiled link rule descriptors for `MappingIR` application.

use norn_core::AdmittedCore;
use norn_ir::{LinkId, ObjectTypeName};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::mapping) enum LinkBindingKind {
    Direct,
    Identity,
}

impl LinkBindingKind {
    pub(super) const fn from_identity(identity_binding: bool) -> Self {
        if identity_binding {
            Self::Identity
        } else {
            Self::Direct
        }
    }
}

#[derive(Debug, Clone)]
pub(in crate::mapping) struct CompiledLink {
    pub(in crate::mapping) link: LinkId,
    pub(in crate::mapping) expression: AdmittedCore,
    pub(in crate::mapping) target_type: ObjectTypeName,
    pub(in crate::mapping) binding: LinkBindingKind,
    pub(in crate::mapping) required: bool,
    pub(in crate::mapping) reviewed_references: Vec<norn_ir::mapping_evidence::ReviewedReference>,
    pub(in crate::mapping) chunks: Vec<AdmittedCore>,
    pub(in crate::mapping) source_fields: Vec<String>,
}

pub(in crate::mapping) enum LinkTargetResolution {
    Clear,
    Target(String),
}
