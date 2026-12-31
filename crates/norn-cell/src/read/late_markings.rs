use std::collections::{BTreeMap, BTreeSet};

use super::batch::{RECORD_READ_BATCH, batch_binding};
use super::objects::EffectiveMarkings;
use super::saved_input::StoredMarkings;
use super::{ClassifiedRecord, HostReader, to_u64};
use crate::engine::{SqlEngine, SqlRow, params};
use crate::error::CellError;
use crate::marking_evidence::EvidenceKey;
use crate::system::{
    MARKING_CURRENT, MARKING_OCCURRENCE, MARKING_SNAPSHOT, MARKING_SUBJECT, MARKING_VERSION,
};

type Labels = BTreeSet<String>;
type Placed = BTreeMap<String, Labels>;

#[derive(Debug, Clone)]
pub(crate) struct SlotMarkings(EffectiveMarkings);

impl SlotMarkings {
    pub(super) const fn new(markings: EffectiveMarkings) -> Self {
        Self(markings)
    }
}

#[derive(Debug, Default)]
struct Late {
    whole: Labels,
    properties: Placed,
    released: Placed,
}

struct Row<'a> {
    object_type: &'a str,
    id: &'a str,
    current: bool,
    slots: EffectiveMarkings,
    whole: Labels,
}

fn placed(slots: &EffectiveMarkings) -> Placed {
    slots
        .iter()
        .map(|(property, labels)| (property.clone(), labels.iter().cloned().collect()))
        .collect()
}

fn without(placed: &mut Placed, held: &Placed) {
    for (property, labels) in placed {
        if let Some(held) = held.get(property) {
            labels.retain(|label| !held.contains(label));
        }
    }
}

fn hold(slots: &mut EffectiveMarkings, property: String, labels: Labels) {
    if !labels.is_empty() {
        let held = slots.entry(property).or_default();
        let all: Labels = held.drain(..).chain(labels).collect();
        held.extend(all);
    }
}

impl<E: SqlEngine> HostReader<'_, E> {
    pub(crate) fn joined_markings(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
        version: Option<u64>,
    ) -> Result<Option<(StoredMarkings, Labels)>, CellError> {
        self.conn.read_snapshot(|| {
            let Some((slots, whole)) =
                self.effective_and_occurrence_markings(world, object_type, id, version)?
            else {
                return Ok(None);
            };
            let mut row = Row {
                object_type,
                id,
                current: version.is_none(),
                slots: slots.0,
                whole,
            };
            self.join_declared(world, std::slice::from_mut(&mut row))?;
            Ok(Some((StoredMarkings::new(row.slots), row.whole)))
        })
    }

    pub(super) fn joined_records<'r>(
        &self,
        world: &str,
        records: Vec<ClassifiedRecord<'r, SlotMarkings>>,
    ) -> Result<Vec<ClassifiedRecord<'r, StoredMarkings>>, CellError> {
        let mut known = Vec::with_capacity(records.len());
        let mut rows = Vec::with_capacity(records.len());
        for classified in records {
            let proven = classified.markings.is_some();
            if let Some(slots) = classified.markings {
                rows.push(Row {
                    object_type: &classified.record.object_type,
                    id: &classified.record.id,
                    current: true,
                    slots: slots.0,
                    whole: classified.occurrence,
                });
            }
            known.push((classified.record, classified.held, proven));
        }
        self.join_declared(world, &mut rows)?;
        let mut joined = rows.into_iter();
        known
            .into_iter()
            .map(|(record, held, proven)| {
                let row = if proven {
                    let row = joined.next();
                    Some(row.ok_or(CellError::OutOfRange("joined marking rows"))?)
                } else {
                    None
                };
                let (markings, occurrence) = row.map_or_else(
                    || (None, Labels::new()),
                    |row| (Some(StoredMarkings::new(row.slots)), row.whole),
                );
                Ok(ClassifiedRecord {
                    record,
                    held,
                    markings,
                    occurrence,
                })
            })
            .collect()
    }

    pub fn surely_withheld(
        &self,
        world: &str,
        object_type: &str,
        ids: &BTreeSet<&str>,
        revealed: &BTreeSet<String>,
    ) -> Result<BTreeSet<String>, CellError> {
        let mut sure = BTreeSet::new();
        let Ok(contract) = self.model.query_contract(object_type) else {
            return Ok(sure);
        };
        let withheld: Vec<&str> = contract
            .properties
            .iter()
            .filter(|property| {
                let mut markings = property.markings.iter();
                markings.any(|marking| !revealed.contains(marking.as_str()))
            })
            .map(|property| property.id.as_str())
            .collect();
        if withheld.is_empty() || !self.model.joins_markings() {
            return Ok(sure);
        }
        let Some(withheld) = batch_binding(&withheld)? else {
            return Ok(sure);
        };
        let ids: Vec<&str> = ids.iter().copied().collect();
        for chunk in ids.chunks(RECORD_READ_BATCH) {
            let mut released = BTreeSet::new();
            self.maybe_released(world, object_type, chunk, &withheld, &mut released)?;
            let kept = chunk.iter().filter(|id| !released.contains(**id));
            sure.extend(kept.map(|id| (*id).to_owned()));
        }
        Ok(sure)
    }

    fn maybe_released(
        &self,
        world: &str,
        object_type: &str,
        ids: &[&str],
        withheld: &str,
        released: &mut BTreeSet<String>,
    ) -> Result<(), CellError> {
        let Some(binding) = batch_binding(&ids)? else {
            if let [id] = ids {
                released.insert((*id).to_owned());
                return Ok(());
            }
            let (left, right) = ids.split_at(ids.len() / 2);
            self.maybe_released(world, object_type, left, withheld, released)?;
            return self.maybe_released(world, object_type, right, withheld, released);
        };
        let found = self.conn.query(
            &format!(
                r#"SELECT q.value, c.markings IS NOT m.markings, m.world, m.object_type,
                    ms.id, s.version, m.version, ms.subject, m.subject
                FROM json_each(?3) AS q
                CROSS JOIN "{MARKING_SUBJECT}" AS ms ON ms.world = ?1
                    AND ms.object_type = ?2 AND ms.id = q.value
                CROSS JOIN "{MARKING_SNAPSHOT}" AS s ON s.world = ?1
                    AND s.object_type = ?2 AND s.id = ms.id AND s.is_current = 1
                CROSS JOIN json_each(?4) AS p
                CROSS JOIN "{MARKING_VERSION}" AS m ON m.world = ?1
                    AND m.object_type = ?2 AND m.subject = ms.subject
                    AND m.property = p.value AND m.version = s.version
                LEFT JOIN "{MARKING_CURRENT}" AS c ON c.world = ?1
                    AND c.object_type = ?2 AND c.subject = ms.subject
                    AND c.property = m.property"#
            ),
            params![world, object_type, binding, withheld],
        )?;
        for raw in found {
            let row = SqlRow(raw);
            let (id, changed): (String, i64) = (row.get(0)?, row.get(1)?);
            let (slot_world, slot_type, slot_id): (String, String, String) =
                (row.get(2)?, row.get(3)?, row.get(4)?);
            let requested = EvidenceKey {
                world,
                object_type,
                id: &id,
                version: row.get(5)?,
            };
            let stored = EvidenceKey {
                world: &slot_world,
                object_type: &slot_type,
                id: &slot_id,
                version: row.get(6)?,
            };
            let (subject, slot) = (row.get(7)?, row.get(8)?);
            if changed != 0 || !crate::marking_evidence::same_slot(requested, stored, subject, slot)
            {
                released.insert(id);
            }
        }
        Ok(())
    }

    pub(crate) fn late_markings(
        &self,
        world: &str,
        object_type: &str,
        id: &str,
    ) -> Result<Placed, CellError> {
        let Some((slots, whole)) =
            self.effective_and_occurrence_markings(world, object_type, id, None)?
        else {
            return Ok(Placed::new());
        };
        let mut held = placed(&slots.0);
        held.insert(MARKING_OCCURRENCE.to_owned(), whole.clone());
        let mut row = Row {
            object_type,
            id,
            current: true,
            slots: slots.0,
            whole,
        };
        self.join_declared(world, std::slice::from_mut(&mut row))?;
        let mut late = placed(&row.slots);
        late.insert(MARKING_OCCURRENCE.to_owned(), row.whole);
        without(&mut late, &held);
        late.retain(|_, labels| !labels.is_empty());
        Ok(late)
    }

    fn join_declared(&self, world: &str, rows: &mut [Row<'_>]) -> Result<(), CellError> {
        if !self.model.joins_markings() {
            return Ok(());
        }
        let mut late = Vec::new();
        for row in rows {
            if let Some(found) = self.declared_later(row)? {
                late.push((row, found));
            }
        }
        for chunk in late.chunks_mut(RECORD_READ_BATCH) {
            self.find_released(world, chunk)?;
        }
        for (row, mut found) in late {
            if !found.properties.is_empty() {
                without(&mut found.properties, &found.released);
                self.model
                    .close_computed_markings(row.object_type, &mut found.properties)?;
                without(&mut found.properties, &found.released);
            }
            let joined = !found.whole.is_empty()
                || found.properties.iter().any(|(property, labels)| {
                    let held = row.slots.get(property);
                    labels
                        .iter()
                        .any(|label| !held.is_some_and(|held| held.contains(label)))
                });
            if joined {
                self.note_joined();
            }
            for (property, labels) in found.properties {
                hold(&mut row.slots, property, labels);
            }
            row.whole.extend(found.whole);
        }
        Ok(())
    }

    fn declared_later(&self, row: &Row<'_>) -> Result<Option<Late>, CellError> {
        let contract = self.model.query_contract(row.object_type)?;
        let mut late = Late::default();
        for id in &contract.markings {
            if !row.whole.contains(id.as_str()) {
                late.whole.insert(id.as_str().to_owned());
            }
        }
        let mut missing = false;
        for property in &contract.properties {
            let held = row.slots.get(property.id.as_str());
            for id in &property.markings {
                if !held.is_some_and(|held| held.iter().any(|label| label == id.as_str())) {
                    missing = true;
                    late.properties
                        .entry(property.id.as_str().to_owned())
                        .or_default()
                        .insert(id.as_str().to_owned());
                }
            }
        }
        if missing {
            for property in &contract.properties {
                late.properties
                    .entry(property.id.as_str().to_owned())
                    .or_default();
            }
        }
        Ok((missing || !late.whole.is_empty()).then_some(late))
    }

    fn find_released(
        &self,
        world: &str,
        rows: &mut [(&mut Row<'_>, Late)],
    ) -> Result<(), CellError> {
        let mut asked = Vec::new();
        for (position, (row, late)) in rows.iter().enumerate() {
            if row.current && !late.properties.is_empty() {
                let mut reached = late.properties.clone();
                self.model
                    .close_computed_markings(row.object_type, &mut reached)?;
                reached.retain(|_, labels| !labels.is_empty());
                let properties: Vec<String> = reached.into_keys().collect();
                asked.push((position, row.object_type, row.id, properties));
            }
        }
        if asked.is_empty() {
            return Ok(());
        }
        let Some(binding) = batch_binding(&asked)? else {
            if rows.len() < 2 {
                return Err(CellError::OutOfRange("released marking read"));
            }
            let (left, right) = rows.split_at_mut(rows.len() / 2);
            self.find_released(world, left)?;
            return self.find_released(world, right);
        };
        let found = self.conn.query(
            &format!(
                r#"SELECT json_extract(q.value, '$[0]'), m.property, m.markings, m.world,
                    m.object_type, ms.id, s.version, m.version, ms.subject, m.subject
                FROM json_each(?2) AS q
                CROSS JOIN "{MARKING_SUBJECT}" AS ms ON ms.world = ?1
                    AND ms.object_type = json_extract(q.value, '$[1]')
                    AND ms.id = json_extract(q.value, '$[2]')
                CROSS JOIN "{MARKING_SNAPSHOT}" AS s ON s.world = ?1
                    AND s.object_type = ms.object_type AND s.id = ms.id AND s.is_current = 1
                CROSS JOIN json_each(q.value, '$[3]') AS p
                CROSS JOIN "{MARKING_VERSION}" AS m ON m.world = ?1
                    AND m.object_type = ms.object_type AND m.subject = ms.subject
                    AND m.property = p.value AND m.version = s.version"#
            ),
            params![world, binding],
        )?;
        for raw in found {
            let row = SqlRow(raw);
            let position = to_u64(row.get(0)?, "released marking position")?;
            let (asked, late) = usize::try_from(position)
                .ok()
                .and_then(|position| rows.get_mut(position))
                .ok_or(CellError::OutOfRange("released marking position"))?;
            let (slot_world, slot_type, slot_id): (String, String, String) =
                (row.get(3)?, row.get(4)?, row.get(5)?);
            let requested = EvidenceKey {
                world,
                object_type: asked.object_type,
                id: asked.id,
                version: row.get(6)?,
            };
            let stored = EvidenceKey {
                world: &slot_world,
                object_type: &slot_type,
                id: &slot_id,
                version: row.get(7)?,
            };
            if crate::marking_evidence::same_slot(requested, stored, row.get(8)?, row.get(9)?) {
                let labels: Labels = serde_json::from_str(&row.get::<String>(2)?)?;
                late.released.insert(row.get(1)?, labels);
            }
        }
        Ok(())
    }
}
