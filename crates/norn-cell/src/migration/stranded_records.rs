use std::collections::{BTreeMap, BTreeSet};

use norn_checker::EffectiveCatalog;
use norn_ir::{ActionWrite, ArtifactEnvelope, ArtifactKind, JsonValue, WriteChange};

use serde::Deserialize as _;

use super::{InvariantScanCursor, MAX_LAW_CHECKED_OBJECTS, query_invariant_object_page, refused};
use crate::engine::{SqlEngine, SqlRow};
use crate::error::{CellError, RecordAt, StrandedType};
use crate::model::Model;
use crate::read::HostReader;

#[derive(Clone, Copy, Default)]
struct Reach {
    written: bool,
    changed: bool,
}

impl Reach {
    fn join(self, other: Self) -> Self {
        Self {
            written: self.written || other.written,
            changed: self.changed || other.changed,
        }
    }

    const fn loses(self, after: Self) -> bool {
        (self.written && !after.written) || (self.changed && !after.changed)
    }
}

#[derive(Default)]
struct Writers(BTreeMap<String, Reach>);

impl Writers {
    fn of(canonical_set: &str) -> Result<Self, CellError> {
        let mut found = BTreeMap::<String, Reach>::new();
        for artifact in serde_json::from_str::<Vec<ArtifactEnvelope>>(canonical_set)? {
            if artifact.kind() != ArtifactKind::Action {
                continue;
            }
            let JsonValue::Object(mut payload) = artifact.payload.to_json_value() else {
                continue;
            };
            let Some(declared) = payload.remove("writes") else {
                continue;
            };
            let writes: Vec<ActionWrite> = declared
                .decode()
                .map_err(|error| CellError::DefinitionReceiptInvalid(error.to_string()))?;
            for write in writes {
                let reach = Reach {
                    written: true,
                    changed: write.change != WriteChange::Created,
                };
                let held = found.entry(write.entity_kind).or_default();
                *held = held.join(reach);
            }
        }
        Ok(Self(found))
    }

    fn reach<'n>(&self, names: impl Iterator<Item = &'n str>) -> Reach {
        names
            .filter_map(|name| self.0.get(name))
            .fold(Reach::default(), |all, reach| all.join(*reach))
    }
}

pub const CONFIRM_READ_ONLY: &str = "confirmReadOnly";

pub(crate) fn confirmed(diff: &serde_json::Value) -> Result<BTreeSet<String>, CellError> {
    diff.get(CONFIRM_READ_ONLY).map_or_else(
        || Ok(BTreeSet::new()),
        |names| Ok(BTreeSet::deserialize(names)?),
    )
}

pub(crate) fn check<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &EffectiveCatalog,
    (before, after): (Option<&str>, &str),
    confirmed: &BTreeSet<String>,
) -> Result<(), CellError> {
    let before = before.map(Writers::of).transpose()?.unwrap_or_default();
    let after = Writers::of(after)?;
    let mut losing = BTreeSet::new();
    for held in previous.object_types() {
        let name = held.name.as_str();
        let Some(Ok(kept)) = candidate.object_type_named(name) else {
            continue;
        };
        let names = || {
            std::iter::once(name)
                .chain(kept.lineage.iter().map(|parent| parent.as_str()))
                .chain(kept.interfaces.iter().map(|interface| interface.as_str()))
        };
        if before.reach(names()).loses(after.reach(names())) {
            losing.insert(name.to_owned());
        }
    }
    if let Some(name) = confirmed.difference(&losing).next() {
        return Err(refused(format!(
            "{CONFIRM_READ_ONLY} names `{name}`, but this change does not take away the last action that changes it"
        )));
    }
    let reader = HostReader::new(engine, previous);
    let mut types = Vec::new();
    for name in losing.difference(confirmed) {
        let (records, complete) = stored(engine, &reader, previous, name)?;
        if !records.is_empty() {
            types.push(StrandedType {
                object_type: name.clone(),
                records,
                complete,
            });
        }
    }
    if types.is_empty() {
        Ok(())
    } else {
        Err(CellError::DefinitionRecordsStranded { types })
    }
}

fn stored<E: SqlEngine>(
    engine: &E,
    reader: &HostReader<'_, E>,
    previous: &Model,
    name: &str,
) -> Result<(Vec<RecordAt>, bool), CellError> {
    let Some(root) = previous.tables(name)?.first().copied() else {
        return Ok((Vec::new(), true));
    };
    let types = [name.to_owned()];
    let limit = usize::try_from(MAX_LAW_CHECKED_OBJECTS).unwrap_or(usize::MAX);
    let mut found = Vec::new();
    let mut cursor: Option<InvariantScanCursor> = None;
    loop {
        let rows = query_invariant_object_page(engine, &root.table, &types, cursor.as_ref(), 500)?;
        if rows.is_empty() {
            return Ok((found, true));
        }
        for values in rows {
            if found.len() == limit {
                return Ok((found, false));
            }
            let row = SqlRow(values);
            let (world, id): (String, String) = (row.get(0)?, row.get(1)?);
            let version = reader.version(&world, name, &id)?;
            found.push(RecordAt {
                world: world.clone(),
                id: id.clone(),
                version,
            });
            cursor = Some(InvariantScanCursor { world, id });
        }
    }
}
