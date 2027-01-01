use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::ModelDefinitionSnapshot;

macro_rules! export_opt_serde {
    ($ty:ty, $as_opt:ident) => {
        impl Serialize for $ty {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                self.$as_opt().serialize(s)
            }
        }
        impl<'de> Deserialize<'de> for $ty {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                Ok(Self::from_option(Option::deserialize(d)?))
            }
        }
    };
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum ExportInitialModel {
    #[default]
    None,
    Snapshot(ModelDefinitionSnapshot),
}
impl ExportInitialModel {
    #[must_use]
    pub fn from_option(s: Option<ModelDefinitionSnapshot>) -> Self {
        s.map_or(Self::None, Self::Snapshot)
    }
    #[must_use]
    pub const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }
    #[must_use]
    pub const fn is_some(&self) -> bool {
        !self.is_none()
    }
    #[must_use]
    pub const fn as_ref(&self) -> Option<&ModelDefinitionSnapshot> {
        match self {
            Self::None => None,
            Self::Snapshot(m) => Some(m),
        }
    }
}
export_opt_serde!(ExportInitialModel, as_ref);

#[derive(Debug, Clone, Copy)]
pub(crate) enum ExportInitialModelRef<'a> {
    None,
    Snapshot(&'a ModelDefinitionSnapshot),
}
impl<'a> ExportInitialModelRef<'a> {
    pub(crate) const fn from_option(s: Option<&'a ModelDefinitionSnapshot>) -> Self {
        match s {
            Some(m) => Self::Snapshot(m),
            None => Self::None,
        }
    }
    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde skip_serializing_if requires &self"
    )]
    pub(crate) const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }
}
impl ExportInitialModelRef<'_> {
    pub(crate) fn kept(self) -> ExportInitialModel {
        match self {
            Self::None => ExportInitialModel::None,
            Self::Snapshot(model) => ExportInitialModel::Snapshot(model.clone()),
        }
    }
}
impl Serialize for ExportInitialModelRef<'_> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::None => s.serialize_none(),
            Self::Snapshot(m) => s.serialize_some(m),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ExportStorageVersion {
    #[default]
    LegacyV1,
    Version(u32),
}
impl ExportStorageVersion {
    #[must_use]
    pub const fn from_option(v: Option<u32>) -> Self {
        match v {
            Some(v) => Self::Version(v),
            None => Self::LegacyV1,
        }
    }
    #[must_use]
    pub const fn is_legacy(self) -> bool {
        matches!(self, Self::LegacyV1)
    }
    #[must_use]
    pub const fn effective(self) -> u32 {
        match self {
            Self::LegacyV1 => 1,
            Self::Version(v) => v,
        }
    }
    #[must_use]
    pub const fn as_option(self) -> Option<u32> {
        match self {
            Self::LegacyV1 => None,
            Self::Version(v) => Some(v),
        }
    }
}
export_opt_serde!(ExportStorageVersion, as_option);

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde skip_serializing_if requires &self"
)]
pub(crate) const fn is_legacy_storage_version(version: &ExportStorageVersion) -> bool {
    version.is_legacy()
}
