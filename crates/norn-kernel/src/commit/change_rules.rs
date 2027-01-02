use std::collections::{BTreeMap, BTreeSet};

use norn_checker::{EffectiveObjectType, EffectiveProperty};
use norn_ir::Keyed as _;
use norn_ir::{Lifecycle, ObjectTypeName, PropertyId};

#[derive(Debug, Clone, Default)]
pub struct ChangeRules {
    append_only: bool,
    create_only: BTreeSet<PropertyId>,
    lifecycles: BTreeMap<PropertyId, Lifecycle>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChangeRulesUnavailable {
    #[error(transparent)]
    View(#[from] norn_checker::EffectiveViewRefused),
    #[error("{} has no effective definition", .0.as_str())]
    Type(ObjectTypeName),
    #[error("lifecycle {}.{} has no resolvable states", .object_type.as_str(), .property.as_str())]
    Lifecycle {
        object_type: ObjectTypeName,
        property: PropertyId,
    },
}

impl ChangeRules {
    pub(crate) fn of(object: &EffectiveObjectType) -> Result<Self, ChangeRulesUnavailable> {
        if let Some(property) = object.unresolved_lifecycles.first() {
            return Err(ChangeRulesUnavailable::Lifecycle {
                object_type: object.name.clone(),
                property: property.clone(),
            });
        }
        Ok(Self {
            append_only: object.append_only,
            create_only: object
                .properties
                .iter()
                .filter(|property| property.immutable_after_create())
                .map(|property: &EffectiveProperty| property.id.clone())
                .collect(),
            lifecycles: object
                .lifecycles
                .iter()
                .map(|held| (held.lifecycle.property.clone(), held.lifecycle.clone()))
                .keyed(),
        })
    }

    #[must_use]
    pub const fn append_only(&self) -> bool {
        self.append_only
    }

    #[must_use]
    pub fn is_create_only(&self, property: &str) -> bool {
        self.create_only
            .iter()
            .any(|known| known.as_str() == property)
    }

    #[must_use]
    pub fn is_lifecycle(&self, property: &str) -> bool {
        self.lifecycle(property).is_some()
    }

    #[must_use]
    pub fn lifecycle(&self, property: &str) -> Option<&Lifecycle> {
        self.lifecycles()
            .find(|lifecycle| lifecycle.property.as_str() == property)
    }

    pub fn lifecycles(&self) -> impl Iterator<Item = &Lifecycle> {
        self.lifecycles.values()
    }

    pub fn freezing(&self) -> impl Iterator<Item = &Lifecycle> {
        self.lifecycles()
            .filter(|lifecycle| !lifecycle.immutable.is_empty())
    }

    #[must_use]
    pub fn restrict_changes(&self) -> bool {
        self.append_only || !self.create_only.is_empty() || self.freezing().next().is_some()
    }
}
