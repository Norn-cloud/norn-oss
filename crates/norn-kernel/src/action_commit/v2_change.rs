use std::collections::BTreeSet;

use norn_ir::v2::core::ReadPath;
use norn_ir::{Lifecycle, ObjectTypeName, PropertyId, lifecycle_codes};

use crate::cell_host::{CellHost, CommitError, FactKey, FactVersion, JsonObject};
use crate::commit::ChangeRules;
use crate::commit::immutable::{ChangeRefusal, check_stored_change};
use crate::decision_commit::{DecisionRefusal, TypeCatalog};
use crate::refusal::{CREATE_ONLY_FIELD, IMMUTABLE_OBJECT, RefusalCategory};

use super::super::types::ActionRefusal;
use super::bind::state;
use super::owned::MAX_KEY_BYTES;
use super::rules::Snapshot;
use super::{Bound, Refused, typed, unwired};

pub(super) const STORE_REFUSED: &str = "commit.refused";

pub(super) fn rules_of<'c, X>(
    catalog: &'c TypeCatalog<'_>,
    object_type: &ObjectTypeName,
) -> Result<&'c ChangeRules, Refused<X>> {
    catalog
        .change_rules(object_type)
        .map_err(|error| unwired(&error.to_string()))?
        .ok_or_else(|| unwired(&format!("{} is not declared", object_type.as_str())))
}

pub(super) fn stored_state(
    catalog: &TypeCatalog<'_>,
    row: &Bound,
    (values, property): (Option<&JsonObject>, &str),
) -> Option<String> {
    let absent = values.is_some_and(|values| !values.contains_key(property));
    if row.state.exists() && absent {
        catalog.default_state(&row.key.object_type, property)
    } else {
        state(values, property)
    }
}

pub(super) fn rests_frozen(catalog: &TypeCatalog<'_>, row: &Bound, lifecycle: &Lifecycle) -> bool {
    let property = lifecycle.property.as_str();
    row.state.decides(property);
    row.state.settles(property);
    row.state.exists()
        && stored_state(catalog, row, (row.state.carried(), property))
            .is_some_and(|held| lifecycle.immutable.contains(&held))
}

pub(super) fn is_change_code(code: &str) -> bool {
    [
        IMMUTABLE_OBJECT,
        lifecycle_codes::IMMUTABLE_STATE_WRITE,
        CREATE_ONLY_FIELD,
    ]
    .contains(&code)
}

fn refused<X>(refusal: &ChangeRefusal) -> Refused<X> {
    let (code, message) = match refusal {
        ChangeRefusal::AppendOnly => (
            IMMUTABLE_OBJECT,
            "a saved record of this type never changes".to_owned(),
        ),
        ChangeRefusal::FrozenState => (
            lifecycle_codes::IMMUTABLE_STATE_WRITE,
            "the record is in an immutable state; only a declared transition can change it"
                .to_owned(),
        ),
        ChangeRefusal::CreateOnly { property } => (
            CREATE_ONLY_FIELD,
            format!("{property} is set at creation and cannot change"),
        ),
    };
    typed(code, RefusalCategory::Precondition, &message)
}

pub(super) fn read_by_changes<'n, X>(
    catalog: &TypeCatalog<'_>,
    row: &Bound,
    written: impl Iterator<Item = &'n String>,
) -> Result<Vec<ReadPath>, Refused<X>> {
    let rules = rules_of(catalog, &row.key.object_type)?;
    let written: BTreeSet<&str> = written.map(String::as_str).collect();
    let decides = |lifecycle: &&Lifecycle| {
        written.contains(lifecycle.property.as_str())
            || !written.is_empty() && !lifecycle.immutable.is_empty()
    };
    let read = rules.lifecycles().filter(decides);
    Ok(read
        .map(|lifecycle| ReadPath {
            alias: row.name.clone(),
            hops: Vec::new(),
            property: lifecycle.property.clone(),
        })
        .collect())
}

pub(super) fn check_named<X>(
    catalog: &TypeCatalog<'_>,
    row: &Bound,
    written: &BTreeSet<String>,
) -> Result<(), Refused<X>> {
    if written.is_empty() || !row.state.exists() {
        return Ok(());
    }
    let rules = rules_of(catalog, &row.key.object_type)?;
    if rules.append_only() {
        return Err(refused(&ChangeRefusal::AppendOnly));
    }
    let plain = written
        .iter()
        .any(|property| rules.lifecycle(property).is_none());
    if plain {
        for lifecycle in rules.freezing() {
            if rests_frozen(catalog, row, lifecycle) {
                return Err(refused(&ChangeRefusal::FrozenState));
            }
        }
    }
    written
        .iter()
        .find(|property| rules.is_create_only(property))
        .map_or(Ok(()), |property| {
            Err(refused(&ChangeRefusal::CreateOnly {
                property: property.clone(),
            }))
        })
}

pub(super) fn read_by_links<H: CellHost + ?Sized>(
    host: &H,
    catalog: &TypeCatalog<'_>,
    row: &Bound,
) -> Result<Vec<ReadPath>, Refused<H::Error>> {
    let rules = rules_of(catalog, &row.key.object_type)?;
    let states_more = |kept: &ObjectTypeName| -> Result<bool, Refused<H::Error>> {
        let kept = rules_of(catalog, kept)?;
        Ok(kept.append_only() != rules.append_only() || !kept.freezing().eq(rules.freezing()))
    };
    let mut narrower = false;
    for held in catalog
        .types_within(&row.key.object_type)
        .unwrap_or_default()
    {
        narrower |= states_more(&held.name)?;
    }
    if narrower {
        let kept = host
            .load_projected(&row.key, &[], MAX_KEY_BYTES)
            .map_err(super::super::host_failure)?
            .and_then(|kept| kept.concrete_type);
        if kept.as_ref().map_or(Ok(true), states_more)? {
            return Err(unwired(&format!(
                "{} is bound by a type that doesn't state all its change rules",
                row.name
            )));
        }
    }
    Ok(rules
        .freezing()
        .map(|lifecycle| ReadPath {
            alias: row.name.clone(),
            hops: Vec::new(),
            property: lifecycle.property.clone(),
        })
        .collect())
}

pub(super) fn check_relinked<X>(catalog: &TypeCatalog<'_>, row: &Bound) -> Result<(), Refused<X>> {
    let rules = rules_of(catalog, &row.key.object_type)?;
    if rules.append_only() {
        return Err(refused(&ChangeRefusal::AppendOnly));
    }
    for lifecycle in rules.freezing() {
        if rests_frozen(catalog, row, lifecycle) {
            return Err(refused(&ChangeRefusal::FrozenState));
        }
    }
    Ok(())
}

pub(super) fn check_replaced<X>(
    catalog: &TypeCatalog<'_>,
    row: &Bound,
    after: Option<&JsonObject>,
) -> Result<(), Refused<X>> {
    let Some(before) = row.state.carried() else {
        return Ok(());
    };
    check_stored_change(catalog, &row.key, (before, after), false)
        .map_err(|reason| {
            ActionRefusal::Decision(DecisionRefusal::from_commit(CommitError::EffectiveValues {
                key: row.key.clone(),
                reason,
            }))
        })?
        .map_err(|refusal| refused(&refusal))
}

pub(super) fn store_refusal<X>(error: CommitError<X>) -> Refused<X> {
    if matches!(
        error,
        CommitError::ImmutableObject { .. }
            | CommitError::ImmutableStateWrite { .. }
            | CommitError::CreateOnlyField { .. }
    ) {
        typed(
            STORE_REFUSED,
            RefusalCategory::Precondition,
            "the store refused the change",
        )
    } else {
        ActionRefusal::Decision(DecisionRefusal::from_commit(error))
    }
}

pub(super) fn is_store_change<X>(error: &Refused<X>) -> bool {
    matches!(error, ActionRefusal::V2Domain { refusal, .. } if refusal.code == STORE_REFUSED)
}

fn moved<X>(key: &FactKey, expected: FactVersion, current: FactVersion) -> Refused<X> {
    ActionRefusal::Decision(DecisionRefusal::from_commit(CommitError::Conflict {
        key: key.clone(),
        expected,
        current,
    }))
}

pub(super) fn same_versions<'b, X>(
    rows: impl Iterator<Item = &'b Bound>,
    snapshot: &Snapshot,
) -> Result<(), Refused<X>> {
    for row in rows.filter(|row| row.state.exists()) {
        for (key, version) in snapshot.0.values() {
            if *key == row.key && *version != row.state.version {
                return Err(moved(key, row.state.version, *version));
            }
        }
    }
    Ok(())
}

pub(super) fn still_current<H: CellHost + ?Sized>(
    host: &H,
    bound: &[Bound],
    snapshot: &Snapshot,
) -> Result<(), Refused<H::Error>> {
    let rows = bound
        .iter()
        .filter(|row| row.state.exists())
        .map(|row| (&row.key, row.state.version));
    let read = snapshot.0.values().map(|(key, version)| (key, *version));
    let judged: BTreeSet<(&FactKey, FactVersion)> = rows.chain(read).collect();
    for (key, version) in judged {
        let current = host.load(key).map_err(super::super::host_failure)?.version;
        if current != version {
            return Err(moved(key, version, current));
        }
    }
    Ok(())
}

pub(super) fn whole_row(name: &str) -> ReadPath {
    ReadPath {
        alias: name.to_owned(),
        hops: Vec::new(),
        property: PropertyId(super::super::v2_labels::WHOLE_ROW.to_owned()),
    }
}
