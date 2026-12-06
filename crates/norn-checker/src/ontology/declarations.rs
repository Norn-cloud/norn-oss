//! Structured declaration helpers for ontology pack term and mapping validation.

pub(super) struct TermRelations {
    pub(super) parent: Option<String>,
    pub(super) superseded_by: Option<String>,
    pub(super) domain: Option<String>,
}

pub(super) struct TermDeclaration {
    pub(super) term_id: Option<String>,
    pub(super) term_kind: Option<String>,
    pub(super) status: Option<String>,
    pub(super) relations: TermRelations,
}

pub(super) struct MappingTarget {
    pub(super) term_id: Option<String>,
    pub(super) source_id: Option<String>,
}

pub(super) struct MappingFields {
    pub(super) target: MappingTarget,
    pub(super) relation: Option<String>,
    pub(super) superseded_by: Option<String>,
}
