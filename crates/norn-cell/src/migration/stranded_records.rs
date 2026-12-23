use std::collections::BTreeMap;

use norn_checker::EffectiveCatalog;
use norn_ir::{ActionWrite, ArtifactEnvelope, ArtifactKind, JsonValue, WriteChange};

use super::{query_invariant_object_page, refused};
use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::model::Model;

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

pub(crate) fn check<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &EffectiveCatalog,
    (before, after): (&str, &str),
) -> Result<(), CellError> {
    let (before, after) = (Writers::of(before)?, Writers::of(after)?);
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
        if !before.reach(names()).loses(after.reach(names())) {
            continue;
        }
        let Some(root) = previous.tables(name)?.first().copied() else {
            continue;
        };
        let types = [name.to_owned()];
        if !query_invariant_object_page(engine, &root.table, &types, None, 1)?.is_empty() {
            return Err(refused(format!(
                "records of `{name}` exist, and after this change no action could change them. If the type was renamed, keep its old name; otherwise keep an action that changes `{name}`"
            )));
        }
    }
    Ok(())
}
