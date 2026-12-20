use std::collections::BTreeMap;

use norn_ir::ObjectTypeName;
use norn_ir::v2::claims::ClaimRef;

use super::CommitModel;
use crate::cell_host::FactKey;
use crate::decision_commit::TypeCatalog;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CanonicalKey(FactKey);

impl CanonicalKey {
    #[must_use]
    pub(super) const fn from_canonical(key: FactKey) -> Self {
        Self(key)
    }

    #[must_use]
    pub fn try_from_parent_map(
        key: &FactKey,
        parents: &BTreeMap<ObjectTypeName, Option<ObjectTypeName>>,
    ) -> Option<Self> {
        Self::try_from_parts_with_parents(&key.object_type, &key.key, parents)
    }

    #[must_use]
    pub fn try_from_claim_parent_map(
        claim: &ClaimRef,
        parents: &BTreeMap<ObjectTypeName, Option<ObjectTypeName>>,
    ) -> Option<Self> {
        Self::try_from_parts_with_parents(&claim.object_type, &claim.object_id, parents)
    }

    fn try_from_parts_with_parents(
        object_type: &ObjectTypeName,
        id: &str,
        parents: &BTreeMap<ObjectTypeName, Option<ObjectTypeName>>,
    ) -> Option<Self> {
        let index: BTreeMap<&str, Option<&str>> = parents
            .iter()
            .map(|(child, parent)| (child.as_str(), parent.as_ref().map(ObjectTypeName::as_str)))
            .collect();
        let path =
            crate::counter_identity::walk_ancestry(object_type.as_str(), index.len(), |name| {
                let parent = *index.get(name)?;
                Some(((name, parent), (name, parent)))
            })?;
        let (root, canonical_id) =
            crate::counter_identity::canonical_fact(object_type.as_str(), id, &path);
        Some(Self(FactKey::new(root, canonical_id)))
    }

    #[must_use]
    pub const fn as_fact_key(&self) -> &FactKey {
        &self.0
    }

    #[must_use]
    pub fn into_fact_key(self) -> FactKey {
        self.0
    }

    #[must_use]
    pub const fn object_type(&self) -> &ObjectTypeName {
        &self.0.object_type
    }

    #[must_use]
    pub fn key(&self) -> &str {
        &self.0.key
    }

    #[must_use]
    pub fn to_claim_ref(&self) -> ClaimRef {
        ClaimRef {
            object_type: self.0.object_type.clone(),
            object_id: self.0.key.clone(),
        }
    }

    #[must_use]
    pub fn into_claim_ref(self) -> ClaimRef {
        ClaimRef {
            object_type: self.0.object_type,
            object_id: self.0.key,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum KeyScope<'a> {
    Catalog(&'a TypeCatalog<'a>),
    Parents(&'a BTreeMap<ObjectTypeName, Option<ObjectTypeName>>),
}

impl KeyScope<'_> {
    #[must_use]
    pub fn try_canonical_key(self, key: &FactKey) -> Option<CanonicalKey> {
        match self {
            Self::Catalog(catalog) => CommitModel::new(catalog).try_canonical_key(key),
            Self::Parents(parents) => CanonicalKey::try_from_parent_map(key, parents),
        }
    }

    #[must_use]
    pub fn try_canonical_claim(self, claim: &ClaimRef) -> Option<CanonicalKey> {
        match self {
            Self::Catalog(catalog) => CommitModel::new(catalog).try_canonical_claim(claim),
            Self::Parents(parents) => CanonicalKey::try_from_claim_parent_map(claim, parents),
        }
    }
}
