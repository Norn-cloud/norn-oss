use crate::{LinkId, ObjectTypeName};

pub const TECHNICAL_NAMESPACE: &str = "technical";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TechnicalType {
    Source,
    Dataset,
    Table,
    Column,
    Pipeline,
    Mapping,
    QualityCheck,
    Owner,
    Domain,
}

impl TechnicalType {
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

    #[must_use]
    pub fn of(name: &ObjectTypeName) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|candidate| candidate.type_name() == name.as_str())
    }
}

#[must_use]
pub fn is_technical_type(name: &ObjectTypeName) -> bool {
    name.domain() == Some(TECHNICAL_NAMESPACE)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LineageRelation {
    BackedBy,
    DerivedFrom,
}

impl LineageRelation {
    pub const ALL: [Self; 2] = [Self::BackedBy, Self::DerivedFrom];

    #[must_use]
    pub const fn link_id(self) -> &'static str {
        match self {
            Self::BackedBy => "backed_by",
            Self::DerivedFrom => "derived_from",
        }
    }

    #[must_use]
    pub const fn relation_name(self) -> &'static str {
        match self {
            Self::BackedBy => "backedBy",
            Self::DerivedFrom => "derivedFrom",
        }
    }

    #[must_use]
    pub fn of(link: &LinkId) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|candidate| candidate.link_id() == link.as_str())
    }
}
