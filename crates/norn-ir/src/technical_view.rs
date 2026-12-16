#![doc = " The technical-view vocabulary."]
#![doc = " \"One object definition, two projections\")."]
#![doc = ""]
#![doc = " The OpenMetadata-shaped technical vocabulary is ordinary `EntityIR` object"]
#![doc = " types in the [`TECHNICAL_NAMESPACE`] namespace ([`TechnicalType`]):"]
#![doc = " `Source`, `Dataset`, `Table`, `Column`, `Pipeline`, `Mapping`,"]
#![doc = " `QualityCheck`, `Owner`, and `Domain`. Business types link to them through"]
#![doc = " the two lineage relation families ([`LineageRelation`]): `backed_by` (the"]
#![doc = " source tables a type's facts come from) and `derived_from` (the mapping"]
#![doc = " versions that produce them, and the columns a mapping reads). Lineage is"]
#![doc = " therefore a traversal over ordinary links, not a separate lineage store."]
#![doc = ""]
#![doc = " This module only names the vocabulary. The definitions themselves are"]
#![doc = " `ObjectTypeDef`s (fixtures under `fixtures/ir/entity-v2/technical-view/`),"]
#![doc = " checked by `norn-checker` like any other type; projections"]
#![doc = " (`norn-projections::lineage`) split one artifact set into its business and"]
#![doc = " technical views by these names."]

use crate::{LinkId, ObjectTypeName};

#[doc = " The namespace of the technical-view types."]
pub const TECHNICAL_NAMESPACE: &str = "technical";

#[doc = " One technical-view type."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TechnicalType {
    #[doc = " A system of record (`technical.Source`); its key is a provenance"]
    #[doc = " source record's `system`."]
    Source,
    #[doc = " A collection of tables in one source (`technical.Dataset`)."]
    Dataset,
    #[doc = " One table, `DocType`, or resource (`technical.Table`)."]
    Table,
    #[doc = " One column or field of a table (`technical.Column`)."]
    Column,
    #[doc = " A job that replays mappings (`technical.Pipeline`)."]
    Pipeline,
    #[doc = " One mapping version (`technical.Mapping`); its key is a provenance"]
    #[doc = " record's `mappingVersion`."]
    Mapping,
    #[doc = " A data-quality expectation on a column (`technical.QualityCheck`)."]
    QualityCheck,
    #[doc = " An accountable person or team (`technical.Owner`)."]
    Owner,
    #[doc = " A business or data domain (`technical.Domain`)."]
    Domain,
}

impl TechnicalType {
    #[doc = " Every technical-view type."]
    pub const ALL: [Self; 9] = [
        Self::Source,
        Self::Dataset,
        Self::Table,
        Self::Column,
        Self::Pipeline,
        Self::Mapping,
        Self::QualityCheck,
        Self::Owner,
        Self::Domain,
    ];

    #[doc = " The qualified type name (`technical.Table`)."]
    #[must_use]
    pub const fn type_name(self) -> &'static str {
        match self {
            Self::Source => "technical.Source",
            Self::Dataset => "technical.Dataset",
            Self::Table => "technical.Table",
            Self::Column => "technical.Column",
            Self::Pipeline => "technical.Pipeline",
            Self::Mapping => "technical.Mapping",
            Self::QualityCheck => "technical.QualityCheck",
            Self::Owner => "technical.Owner",
            Self::Domain => "technical.Domain",
        }
    }

    #[doc = " The technical-view type named `name`, if any."]
    #[must_use]
    pub fn of(name: &ObjectTypeName) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|candidate| candidate.type_name() == name.as_str())
    }
}

#[doc = " Whether `name` is in the technical-view namespace."]
#[must_use]
pub fn is_technical_type(name: &ObjectTypeName) -> bool {
    name.domain() == Some(TECHNICAL_NAMESPACE)
}

#[doc = " The two lineage relation families."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LineageRelation {
    #[doc = " `backedBy`: the source tables (or columns) a type's facts come from."]
    BackedBy,
    #[doc = " `derivedFrom`: what a type or a mapping is computed from."]
    DerivedFrom,
}

impl LineageRelation {
    #[doc = " Both families."]
    pub const ALL: [Self; 2] = [Self::BackedBy, Self::DerivedFrom];

    #[doc = " The link id that declares the relation (`backed_by`, `derived_from`)."]
    #[must_use]
    pub const fn link_id(self) -> &'static str {
        match self {
            Self::BackedBy => "backed_by",
            Self::DerivedFrom => "derived_from",
        }
    }

    #[doc = " The ruling's relation name (`backedBy`, `derivedFrom`)."]
    #[must_use]
    pub const fn relation_name(self) -> &'static str {
        match self {
            Self::BackedBy => "backedBy",
            Self::DerivedFrom => "derivedFrom",
        }
    }

    #[doc = " The family a link id declares, if any."]
    #[must_use]
    pub fn of(link: &LinkId) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|candidate| candidate.link_id() == link.as_str())
    }
}
