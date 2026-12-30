use std::collections::{BTreeMap, BTreeSet};

use norn_ir::v2::core::{ReadPath, RulePayloadV3};
use norn_ir::{
    ArtifactEnvelope, InterfaceName, Invariant, ObjectTypeDef, ObjectTypeName, PropertyTypeName,
    RuntimeValue,
};
use norn_kernel::FactKey;
use norn_kernel::action_commit::v2_row_laws::{
    RowRead, RowSettings, actions_decide_every_write, evaluate_row_law, needs_only_the_record,
    reads_settings,
};

use norn_checker::{EffectiveCatalog, EffectiveProperty};

use super::{
    InvariantScanCursor, MAX_LAW_CHECKED_OBJECTS, overlay_candidate_object_values,
    query_invariant_object_page, refused,
};
use crate::engine::{SqlEngine, SqlRow};
use crate::error::{CellError, DefinitionLawFinding};
use crate::model::Model;
use crate::read::{HostReader, ObjectRecord};

fn linked_value<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    world: &str,
    subject: &FactKey,
    values: &BTreeMap<String, RuntimeValue>,
    path: &ReadPath,
) -> Result<Option<RuntimeValue>, String> {
    let mut at = (subject.clone(), values.clone());
    for hop in &path.hops {
        let subject_type = at.0.object_type.as_str();
        let edges = reader
            .links_touching(world, subject_type, &at.0.key)
            .map_err(|e| e.to_string())?;
        let mut targets = edges.into_iter().filter(|edge| {
            edge.link == hop.as_str()
                && edge.source == at.0.key
                && reader.model().is_a(subject_type, &edge.source_type)
        });
        let Some(edge) = targets.next() else {
            return Ok(None);
        };
        if targets.next().is_some() {
            return Err("more than one target on a to-one link".to_owned());
        }
        let record = reader
            .object(world, &edge.target_type, &edge.target)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "the target is absent".to_owned())?;
        at = (
            FactKey::new(record.object_type.as_str(), record.id),
            record.values,
        );
    }
    Ok(at.1.get(path.property.as_str()).cloned())
}

fn push_law_findings(
    (name, id): (&str, &str),
    laws: &[RulePayloadV3],
    read: &mut RowRead<'_>,
    settings: &RowSettings<'_>,
    findings: &mut Vec<DefinitionLawFinding>,
) {
    for law in laws {
        let (message, unchecked) = match evaluate_row_law(law, read, settings) {
            Some(Ok(true)) => continue,
            None => (
                format!(
                    "{name} {id} was not evaluated under {}: it names no trigger alias",
                    law.rule_id
                ),
                true,
            ),
            Some(Ok(false)) => (format!("{name} {id} breaks {}", law.rule_id), false),
            Some(Err(reason)) => (
                format!(
                    "{name} {id} was not evaluated under {}: {reason}",
                    law.rule_id
                ),
                true,
            ),
        };
        findings.push(DefinitionLawFinding {
            object_type: name.to_owned(),
            id: id.to_owned(),
            law: Some(law.rule_id.clone()),
            message,
            unchecked,
        });
    }
}

fn interfaces_unchanged(
    previous: &Model,
    candidate: &Model,
    implemented: &[InterfaceName],
) -> bool {
    let declared = |model: &Model, name: &InterfaceName| {
        model
            .interfaces()
            .find(|known| known.name == *name)
            .cloned()
    };
    let mut pending = implemented.to_vec();
    let mut seen = BTreeSet::new();
    while let Some(interface) = pending.pop() {
        if seen.insert(interface.clone()) {
            let now = declared(candidate, &interface);
            if now != declared(previous, &interface) {
                return false;
            }
            pending.extend(now.into_iter().flat_map(|def| def.extends));
        }
    }
    true
}

fn only_adds_optional_properties(previous: &Model, candidate: &Model, name: &str) -> bool {
    let (Ok(before), Ok(after), Ok(chain)) = (
        previous.query_contract(name),
        candidate.query_contract(name),
        candidate.chain(name),
    ) else {
        return false;
    };
    let optional = |property: &EffectiveProperty| {
        property.nullable && property.default().is_none() && !property.is_computed()
    };
    let contract_fits =
        after
            .properties
            .iter()
            .all(|property| match before.property(property.id.as_str()) {
                Some(held) => {
                    held.is_computed() == property.is_computed()
                        && property.narrowing_reasons_from(held).is_empty()
                }
                None => optional(property),
            });
    contract_fits
        && interfaces_unchanged(previous, candidate, &after.interfaces)
        && chain.iter().all(|owner| {
            let (Ok(old), Ok(new)) = (previous.def(owner), candidate.def(owner)) else {
                return false;
            };
            let mut kept = new.clone();
            kept.properties
                .retain(|property| before.property(property.id.as_str()).is_some());
            kept == *old
                && new
                    .properties
                    .iter()
                    .filter(|property| before.property(property.id.as_str()).is_none())
                    .all(|property| {
                        optional(&EffectiveProperty::from_declared_property(
                            property,
                            candidate.property_types(),
                        ))
                    })
        })
}

fn without_markings(def: &ObjectTypeDef) -> ObjectTypeDef {
    let mut def = def.clone();
    def.markings.clear();
    for property in &mut def.properties {
        property.markings.clear();
    }
    def
}

fn only_changes_markings(previous: &Model, candidate: &Model, name: &str) -> bool {
    let (Ok(after), Ok(chain)) = (candidate.query_contract(name), candidate.chain(name)) else {
        return false;
    };
    let shared = |model: &Model, name: &PropertyTypeName| {
        model
            .property_types()
            .iter()
            .find(|known| known.name == *name)
            .cloned()
    };
    interfaces_unchanged(previous, candidate, &after.interfaces)
        && after
            .referenced_property_types
            .iter()
            .all(|name| shared(previous, name) == shared(candidate, name))
        && chain.iter().all(|owner| {
            let (Ok(old), Ok(new)) = (previous.def(owner), candidate.def(owner)) else {
                return false;
            };
            without_markings(old) == without_markings(new)
        })
}

fn each_saved_id<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    name: &str,
    mut visit: impl FnMut(&str) -> Result<(), CellError>,
) -> Result<(), CellError> {
    let root = reader
        .model()
        .tables(name)?
        .first()
        .copied()
        .ok_or_else(|| refused(format!("the root table of `{name}` is unavailable")))?;
    let types = [name.to_owned()];
    let mut cursor: Option<InvariantScanCursor> = None;
    loop {
        let rows =
            query_invariant_object_page(reader.conn, &root.table, &types, cursor.as_ref(), 500)?;
        if rows.is_empty() {
            return Ok(());
        }
        for values in rows {
            let row = SqlRow(values);
            let (world, id): (String, String) = (row.get(0)?, row.get(1)?);
            if world == crate::MAIN_WORLD {
                visit(&id)?;
            }
            cursor = Some(InvariantScanCursor { world, id });
        }
    }
}

fn each_saved_object<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    name: &str,
    mut visit: impl FnMut(&str, Result<ObjectRecord, CellError>) -> Result<(), CellError>,
) -> Result<(), CellError> {
    each_saved_id(reader, name, |id| {
        let object = reader.authoritative_object(crate::MAIN_WORLD, name, id);
        object
            .transpose()
            .map_or(Ok(()), |object| visit(id, object))
    })
}

fn count_one(checked: &mut u64, object_type: &str) -> Result<(), CellError> {
    *checked = checked.saturating_add(1);
    if *checked > MAX_LAW_CHECKED_OBJECTS {
        return Err(CellError::DefinitionLawUnbounded {
            object_type: object_type.to_owned(),
            limit: MAX_LAW_CHECKED_OBJECTS,
        });
    }
    Ok(())
}

fn decide_laws<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    (name, id): (&str, &str),
    object: &ObjectRecord,
    laws: &[RulePayloadV3],
    settings: &RowSettings<'_>,
    findings: &mut Vec<DefinitionLawFinding>,
) {
    let subject = FactKey::new(name, id);
    let mut read =
        |path: &ReadPath| linked_value(reader, crate::MAIN_WORLD, &subject, &object.values, path);
    push_law_findings((name, id), laws, &mut read, settings, findings);
}

pub const MOST_RECORDS_NAMED: usize = 10;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CommitDecides {
    #[default]
    Never,
    WhenItsFieldsChange,
    AtEverySave,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListedRecords {
    pub count: u64,
    pub ids: Vec<String>,
}

impl ListedRecords {
    fn add(&mut self, id: String) {
        self.count = self.count.saturating_add(1);
        if self.ids.len() < MOST_RECORDS_NAMED {
            self.ids.push(id);
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SavedRecordsUnderLaw {
    pub interface: Option<String>,
    pub commit: CommitDecides,
    pub at_every_action: bool,
    pub reads_computed: bool,
    pub breaking: ListedRecords,
    pub undecided: ListedRecords,
}

pub type SavedRecordsUnderLaws = BTreeMap<(String, String), SavedRecordsUnderLaw>;

fn laws_of_the_type_itself(
    model: &Model,
    object_type: &ObjectTypeName,
) -> Result<Vec<RulePayloadV3>, CellError> {
    let mut laws = Vec::new();
    for owner in model.chain(object_type.as_str())? {
        for law in &model.def(owner)?.invariants {
            laws.extend(
                law.integrity_on(owner, object_type)
                    .map_err(CellError::DefinitionReceiptInvalid)?,
            );
        }
    }
    Ok(laws)
}

fn decided_by(law: &RulePayloadV3, otherwise: CommitDecides) -> CommitDecides {
    if needs_only_the_record(law) {
        CommitDecides::WhenItsFieldsChange
    } else {
        otherwise
    }
}

pub(crate) fn saved_records_under_laws<E: SqlEngine>(
    engine: &E,
    at: u64,
) -> Result<SavedRecordsUnderLaws, CellError> {
    let mut found = SavedRecordsUnderLaws::new();
    let Some((active, model)) = crate::store::active_model(engine)? else {
        return Ok(found);
    };
    for (object_type, interface, law) in model.interface_laws() {
        let key = (
            object_type.to_owned(),
            Invariant::law_id(interface.name.as_str(), law.id.as_str()),
        );
        found.insert(
            key,
            SavedRecordsUnderLaw {
                interface: Some(interface.name.as_str().to_owned()),
                commit: decided_by(&law.rule, CommitDecides::Never),
                ..SavedRecordsUnderLaw::default()
            },
        );
    }
    let policy = Model::v2_write_laws(&serde_json::from_str::<Vec<_>>(&active.canonical_set)?)?;
    let reader = HostReader::new(engine, &model);
    for object_type in model.object_types().map(|def| &def.name) {
        let name = object_type.as_str();
        let mut laws = laws_of_the_type_itself(&model, object_type)?;
        for law in &laws {
            let key = (name.to_owned(), law.rule_id.clone());
            found.entry(key).or_default().commit = decided_by(law, CommitDecides::AtEverySave);
        }
        let known: BTreeSet<_> = laws.iter().map(|law| law.rule_id.clone()).collect();
        let others = policy.laws.get(object_type).into_iter().flatten();
        for law in others.filter(|law| !known.contains(&law.rule_id)) {
            laws.push(law.clone());
        }
        let contract = model.query_contract(name)?;
        for law in &laws {
            let key = (name.to_owned(), law.rule_id.clone());
            let records = found.entry(key).or_default();
            records.at_every_action = actions_decide_every_write(law);
            records.reads_computed = law.program.read_paths().iter().any(|path| {
                let property = contract.property(path.property.as_str());
                path.hops.is_empty() && property.is_some_and(EffectiveProperty::is_computed)
            });
        }
        if laws.is_empty() {
            continue;
        }
        let settings = RowSettings::for_type(&policy, object_type, at)
            .ok_or_else(|| refused(format!("no local date for `{name}`")))?;
        let mut findings = Vec::new();
        each_saved_object(&reader, name, |id, object| {
            let object = object.map_err(|_unread| {
                refused(format!("the record `{id}` of `{name}` can't be read"))
            })?;
            decide_laws(
                &reader,
                (name, id),
                &object,
                &laws,
                &settings,
                &mut findings,
            );
            for finding in findings.drain(..) {
                let key = (finding.object_type, finding.law.unwrap_or_default());
                let records = found.entry(key).or_default();
                if finding.unchecked {
                    records.undecided.add(finding.id);
                } else {
                    records.breaking.add(finding.id);
                }
            }
            Ok(())
        })?;
    }
    found.retain(|_, records| {
        records.breaking.count > 0
            || records.undecided.count > 0
            || records.commit == CommitDecides::Never
    });
    Ok(found)
}

pub(crate) fn validate_candidate_v2_laws<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
    (previous_set, candidate_set): (Option<&[ArtifactEnvelope]>, &[ArtifactEnvelope]),
    candidate_catalog: &EffectiveCatalog,
    (installed_at, post_backfill): (u64, bool),
) -> Result<u64, CellError> {
    let policy = Model::v2_write_laws(candidate_set)?;
    let after = &policy.laws;
    if after.is_empty() {
        return Ok(0);
    }
    let previous_policy = previous_set
        .map(Model::v2_write_laws)
        .transpose()?
        .unwrap_or_default();
    let before = &previous_policy.laws;
    let settings_changed = previous_policy.settings != policy.settings;
    let declared = |model: &Model, name: &str| {
        model
            .object_types()
            .find(|t| t.name.as_str() == name)
            .cloned()
    };
    let active_model = if post_backfill { candidate } else { previous };
    let reader = HostReader::new(engine, active_model);
    let is_kept = |object_type: &ObjectTypeName, laws: &Vec<RulePayloadV3>| {
        let name = object_type.as_str().to_owned();
        let tz_changed =
            previous_policy.timezones.get(object_type) != policy.timezones.get(object_type);
        (!post_backfill && !previous.has_type(&name))
            || (before.get(object_type) == Some(laws)
                && (declared(previous, &name) == declared(candidate, &name)
                    || only_changes_markings(previous, candidate, &name))
                && !((settings_changed || tz_changed) && reads_settings(laws)))
            || (laws.is_empty() && only_adds_optional_properties(previous, candidate, &name))
    };
    let affected: Vec<_> = after
        .iter()
        .filter(|(object_type, laws)| !is_kept(object_type, laws))
        .collect();
    let mut counted = 0_u64;
    for (object_type, _) in &affected {
        let name = object_type.as_str();
        if !reader.quarantined_object_types(name)?.contains(name) {
            each_saved_id(&reader, name, |_| count_one(&mut counted, name))?;
        }
    }
    let (mut checked, mut findings) = (0_u64, Vec::new());
    for (object_type, laws) in affected {
        let name = object_type.as_str().to_owned();
        let settings = RowSettings::for_type(&policy, object_type, installed_at)
            .ok_or_else(|| refused(format!("no local date at install time for `{name}`")))?;
        each_saved_object(&reader, &name, |id, object| {
            let mut object = object?;
            count_one(&mut checked, &name)?;
            if !post_backfill {
                overlay_candidate_object_values(
                    candidate,
                    candidate_catalog,
                    &name,
                    &mut object.values,
                )?;
            }
            decide_laws(
                &reader,
                (&name, id),
                &object,
                laws,
                &settings,
                &mut findings,
            );
            Ok(())
        })?;
    }
    if findings.is_empty() {
        Ok(checked)
    } else {
        Err(CellError::DefinitionLawRefused { findings, checked })
    }
}
