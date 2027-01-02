use std::collections::BTreeSet;

use norn_ir::{Lifecycle, RuntimeObject, RuntimeValue};

use super::change_core::{ChangeVerdict, Edge, FieldChange, Machine, decide_change};
use super::row_owners::{RowOwners, owners_of_changed_rows};
use super::{CanonicalKey, ChangeRules, CommitModel, CommitView};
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
    relinked: bool,
}

impl<'v> RecordChange<'v> {
    pub(crate) const fn new(
        before: &'v RuntimeObject,
        after: Option<&'v RuntimeObject>,
        relinked: bool,
    ) -> Self {
        Self {
            before,
            after,
            relinked,
        }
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
        let deleted = self.after.is_none();
        match decide_change(rules.append_only(), deleted, self.relinked, &changes) {
            ChangeVerdict::Allowed => Ok(()),
            ChangeVerdict::AppendOnly => Err(ChangeRefusal::AppendOnly),
            ChangeVerdict::FrozenState => Err(ChangeRefusal::FrozenState),
            ChangeVerdict::CreateOnly { field } => Err(ChangeRefusal::CreateOnly {
                property: names.get(field).copied().unwrap_or_default().to_owned(),
            }),
        }
    }
}

pub(crate) fn check_stored_change(
    catalog: &TypeCatalog<'_>,
    key: &FactKey,
    (before, after): (&RuntimeObject, Option<&RuntimeObject>),
    relinked: bool,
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
    Ok(
        RecordChange::new(&before, after.as_ref(), relinked).decide(rules, |property| {
            catalog.is_computed(object_type, property)
                || catalog.is_reversal_mark(object_type, property)
        }),
    )
}

pub(super) fn check_changes<E, C, T, V: CommitView + ?Sized>(
    commit: &CellCommit<E, C, T>,
    model: CommitModel<'_, '_>,
    view: &V,
) -> Result<RowOwners, CommitError<V::Error>> {
    let owners = owners_of_changed_rows(commit, model, view)?;
    let mut relinked = owners.clone();
    relinked.extend(commit.links.iter().map(|link| {
        let source = &link.key.source;
        (model.canonical_key(source), source.clone())
    }));
    for write in &commit.writes {
        let stored_as = model.canonical_key(&write.key);
        let relinked = relinked.remove(&stored_as).is_some();
        if write.expected == FactVersion::ABSENT {
            model
                .catalog
                .change_rules(&write.key.object_type)
                .map_err(|error| CommitError::EffectiveValues {
                    key: write.key.clone(),
                    reason: error.to_string(),
                })?;
            continue;
        }
        let after = match &write.mutation {
            FactMutation::Put { values } => After::Saved(values),
            FactMutation::Delete => After::Deleted,
        };
        check_record((model, view), (&stored_as, &write.key), after, relinked)?;
    }
    for (stored_as, key) in relinked {
        check_record((model, view), (&stored_as, &key), After::Same, true)?;
    }
    Ok(owners)
}

#[derive(Clone, Copy)]
enum After<'v> {
    Same,
    Saved(&'v RuntimeObject),
    Deleted,
}

fn check_record<V: CommitView + ?Sized>(
    (model, view): (CommitModel<'_, '_>, &V),
    (stored_as, named): (&CanonicalKey, &FactKey),
    after: After<'_>,
    relinked: bool,
) -> Result<(), CommitError<V::Error>> {
    let stored_as = stored_as.as_fact_key();
    let stored_type = view.concrete(stored_as).map_err(CommitError::Host)?;
    let is_stored = stored_type.is_some();
    let object_type = stored_type.unwrap_or_else(|| named.object_type.clone());
    let key = FactKey::new(object_type.0, named.key.clone());
    let unreadable = |reason: String| CommitError::EffectiveValues {
        key: named.clone(),
        reason,
    };
    let restricted = model
        .catalog
        .change_rules(&key.object_type)
        .map_err(|error| unreadable(error.to_string()))?
        .is_some_and(ChangeRules::restrict_changes);
    if !restricted {
        return Ok(());
    }
    let before = match view.object_values(stored_as).map_err(CommitError::Host)? {
        Some(before) => before,
        None if !is_stored => return Ok(()),
        None => return Err(unreadable("the stored values cannot be read".to_owned())),
    };
    let after = match after {
        After::Same => Some(&before),
        After::Saved(values) => Some(values),
        After::Deleted => None,
    };
    check_stored_change(model.catalog, &key, (&before, after), relinked)
        .map_err(unreadable)?
        .map_err(|refusal| refusal.into_commit(named.clone()))
}
