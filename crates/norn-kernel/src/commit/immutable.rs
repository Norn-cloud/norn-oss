use std::collections::BTreeSet;

use norn_ir::{Lifecycle, RuntimeObject, RuntimeValue};

use super::change_core::{ChangeVerdict, Edge, FieldChange, Machine, decide_change};
use super::{ChangeRules, CommitModel, CommitView};
use crate::cell_host::{CellCommit, CommitError, FactKey, FactMutation, FactVersion};
use crate::decision_commit::TypeCatalog;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ChangeRefusal {
    AppendOnly,
    FrozenState,
    CreateOnly { property: String },
}

impl ChangeRefusal {
    pub(super) fn into_commit<X>(self, key: FactKey) -> CommitError<X> {
        match self {
            Self::AppendOnly => CommitError::ImmutableObject { key },
            Self::FrozenState => CommitError::ImmutableStateWrite { key },
            Self::CreateOnly { property } => CommitError::CreateOnlyField { key, property },
        }
    }
}

#[derive(Default)]
struct Forms<'v>(Vec<&'v RuntimeValue>);

impl<'v> Forms<'v> {
    fn id(&mut self, value: Option<&'v RuntimeValue>) -> Option<usize> {
        let value = value.filter(|value| **value != RuntimeValue::Null)?;
        Some(
            self.0
                .iter()
                .position(|known| *known == value)
                .unwrap_or_else(|| {
                    self.0.push(value);
                    self.0.len().saturating_sub(1)
                }),
        )
    }

    fn state(&self, state: &str) -> Option<usize> {
        self.0
            .iter()
            .position(|known| matches!(known, RuntimeValue::String(text) if text == state))
    }

    fn machine(&self, lifecycle: &Lifecycle) -> Machine {
        let frozen = lifecycle.immutable.iter();
        let edges = lifecycle.transitions.iter().flat_map(|transition| {
            transition
                .from
                .iter()
                .map(|from| (from.as_str(), transition.to.as_str()))
        });
        Machine {
            frozen: frozen.filter_map(|state| self.state(state)).collect(),
            edges: edges
                .filter_map(|(from, to)| {
                    Some(Edge {
                        from: self.state(from)?,
                        to: self.state(to)?,
                    })
                })
                .collect(),
        }
    }
}

pub(crate) struct RecordChange<'v> {
    before: &'v RuntimeObject,
    after: Option<&'v RuntimeObject>,
}

impl<'v> RecordChange<'v> {
    pub(crate) const fn new(before: &'v RuntimeObject, after: Option<&'v RuntimeObject>) -> Self {
        Self { before, after }
    }

    pub(crate) fn decide(
        &self,
        rules: &ChangeRules,
        computed: impl Fn(&str) -> bool,
    ) -> Result<(), ChangeRefusal> {
        let names: Vec<&str> = self
            .before
            .keys()
            .chain(self.after.into_iter().flat_map(RuntimeObject::keys))
            .map(String::as_str)
            .filter(|name| !computed(name))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let changes: Vec<FieldChange> = names
            .iter()
            .map(|name| {
                let mut forms = Forms::default();
                let before = forms.id(self.before.get(*name));
                let after = forms.id(self.after.and_then(|after| after.get(*name)));
                FieldChange {
                    before,
                    after,
                    create_only: rules.is_create_only(name),
                    machine: rules
                        .lifecycle(name)
                        .map(|lifecycle| forms.machine(lifecycle)),
                }
            })
            .collect();
        match decide_change(rules.append_only(), self.after.is_none(), &changes) {
            ChangeVerdict::Allowed => Ok(()),
            ChangeVerdict::AppendOnly => Err(ChangeRefusal::AppendOnly),
            ChangeVerdict::FrozenState => Err(ChangeRefusal::FrozenState),
            ChangeVerdict::CreateOnly { field } => Err(ChangeRefusal::CreateOnly {
                property: names
                    .get(field)
                    .map(|name| (*name).to_owned())
                    .unwrap_or_default(),
            }),
        }
    }
}

pub(crate) fn check_stored_change(
    catalog: &TypeCatalog<'_>,
    key: &FactKey,
    (before, after): (&RuntimeObject, Option<&RuntimeObject>),
) -> Result<Result<(), ChangeRefusal>, String> {
    let object_type = &key.object_type;
    let Some(rules) = catalog
        .change_rules(object_type)
        .map_err(|error| error.to_string())?
        .filter(|rules| rules.restrict_changes())
    else {
        return Ok(Ok(()));
    };
    let normal = |values: &RuntimeObject| {
        catalog
            .normalized_object_values(object_type, values)
            .map(|(values, _)| values)
            .map_err(|error| error.to_string())
    };
    let before = normal(before)?;
    let after = after.map(normal).transpose()?;
    Ok(RecordChange::new(&before, after.as_ref())
        .decide(rules, |property| catalog.is_computed(object_type, property)))
}

pub(super) fn check_changes<E, C, T, V: CommitView + ?Sized>(
    commit: &CellCommit<E, C, T>,
    model: CommitModel<'_, '_>,
    view: &V,
) -> Result<(), CommitError<V::Error>> {
    for write in &commit.writes {
        if write.expected == FactVersion::ABSENT {
            continue;
        }
        let stored_as = model.canonical_key(&write.key);
        let stored_as = stored_as.as_fact_key();
        let object_type = view
            .concrete(stored_as)
            .map_err(CommitError::Host)?
            .unwrap_or_else(|| write.key.object_type.clone());
        let key = FactKey::new(object_type.0, write.key.key.clone());
        let unreadable = |reason: String| CommitError::EffectiveValues {
            key: write.key.clone(),
            reason,
        };
        let restricted = model
            .catalog
            .change_rules(&key.object_type)
            .map_err(|error| unreadable(error.to_string()))?
            .is_some_and(ChangeRules::restrict_changes);
        if !restricted {
            continue;
        }
        let before = view
            .object_values(stored_as)
            .map_err(CommitError::Host)?
            .ok_or_else(|| unreadable("the stored values cannot be read".to_owned()))?;
        let after = match &write.mutation {
            FactMutation::Put { values } => Some(values),
            FactMutation::Delete => None,
        };
        check_stored_change(model.catalog, &key, (&before, after))
            .map_err(unreadable)?
            .map_err(|refusal| refusal.into_commit(write.key.clone()))?;
    }
    Ok(())
}
