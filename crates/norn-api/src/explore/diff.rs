use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{RuntimeObject, RuntimeValue};
use serde::Serialize;

pub(crate) type Rows = BTreeMap<(String, String), ObjectRow>;

#[derive(Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ObjectRow {
    pub object_type: String,
    pub id: String,
    pub scope: String,
    pub version: u64,
    pub values: RuntimeObject,
}

pub(crate) struct Snapshot {
    pub rows: Rows,
    pub commits: u64,
    pub sequence: u64,
    pub effects: Vec<(String, RuntimeValue)>,
    pub artifacts: Vec<serde_json::Value>,
    pub object_types: Vec<serde_json::Value>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FieldChange<'a> {
    before: Option<&'a RuntimeValue>,
    after: Option<&'a RuntimeValue>,
    before_present: bool,
    after_present: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Update<'a> {
    object_type: &'a str,
    id: &'a str,
    fields: BTreeMap<&'a str, FieldChange<'a>>,
    before_version: u64,
    after_version: u64,
}

#[derive(Serialize)]
struct SequenceChange {
    before: u64,
    after: u64,
    delta: i128,
}

impl SequenceChange {
    fn new(before: u64, after: u64) -> Self {
        Self {
            before,
            after,
            delta: i128::from(after).saturating_sub(i128::from(before)),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WorldStateDiff<'a> {
    created: Vec<&'a ObjectRow>,
    updated: Vec<Update<'a>>,
    deleted: Vec<&'a ObjectRow>,
    commits: SequenceChange,
    ledger_sequence: SequenceChange,
    effects: Vec<&'a RuntimeValue>,
}

pub(super) fn diff<'a>(left: &'a Snapshot, right: &'a Snapshot) -> WorldStateDiff<'a> {
    let keys: BTreeSet<_> = left.rows.keys().chain(right.rows.keys()).collect();
    let mut created = Vec::new();
    let mut updated = Vec::new();
    let mut deleted = Vec::new();
    for key in keys {
        match (left.rows.get(key), right.rows.get(key)) {
            (None, Some(after)) => created.push(after),
            (Some(before), None) => deleted.push(before),
            (Some(before), Some(after)) if before != after => {
                let old = &before.values;
                let new = &after.values;
                let fields: BTreeSet<_> = old.keys().chain(new.keys()).collect();
                let fields = fields
                    .into_iter()
                    .filter_map(|field| {
                        let before = old.get(field);
                        let after = new.get(field);
                        (before != after).then_some((
                            field.as_str(),
                            FieldChange {
                                before,
                                after,
                                before_present: before.is_some(),
                                after_present: after.is_some(),
                            },
                        ))
                    })
                    .collect();
                updated.push(Update {
                    object_type: &key.0,
                    id: &key.1,
                    fields,
                    before_version: before.version,
                    after_version: after.version,
                });
            }
            (Some(_), Some(_)) | (None, None) => {}
        }
    }
    let old_effects: BTreeSet<_> = left.effects.iter().map(|(hash, _)| hash).collect();
    let effects = right
        .effects
        .iter()
        .filter_map(|(hash, event)| (!old_effects.contains(hash)).then_some(event))
        .collect();
    WorldStateDiff {
        created,
        updated,
        deleted,
        commits: SequenceChange::new(left.commits, right.commits),
        ledger_sequence: SequenceChange::new(left.sequence, right.sequence),
        effects,
    }
}
