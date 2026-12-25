use norn_ir::v2::core::{ReadPath, RulePayloadV3};
use norn_ir::{ArtifactEnvelope, InterfaceName, RuntimeValue};
use norn_kernel::FactKey;
use norn_kernel::action_commit::v2_row_laws::{
    RowRead, RowSettings, evaluate_row_law, reads_settings,
};

use norn_checker::{EffectiveCatalog, EffectiveProperty};

use super::{
    InvariantScanCursor, MAX_LAW_CHECKED_OBJECTS, overlay_candidate_object_values,
    query_invariant_object_page, refused,
};
use crate::engine::{SqlEngine, SqlRow};
use crate::error::{CellError, DefinitionLawFinding};
use crate::model::Model;
use crate::read::HostReader;

fn linked_value<E: SqlEngine>(
    reader: &HostReader<'_, E>,
    world: &str,
    subject: &FactKey,
    values: &std::collections::BTreeMap<String, RuntimeValue>,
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
    let mut seen = std::collections::BTreeSet::new();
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
    let (mut checked, mut findings) = (0_u64, Vec::new());
    for (object_type, laws) in after {
        let name = object_type.as_str().to_owned();
        let tz_changed =
            previous_policy.timezones.get(object_type) != policy.timezones.get(object_type);
        if (!post_backfill && !previous.has_type(&name))
            || (before.get(object_type) == Some(laws)
                && declared(previous, &name) == declared(candidate, &name)
                && !((settings_changed || tz_changed) && reads_settings(laws)))
            || (laws.is_empty() && only_adds_optional_properties(previous, candidate, &name))
        {
            continue;
        }
        let settings = RowSettings::for_type(&policy, object_type, installed_at)
            .ok_or_else(|| refused(format!("no local date at install time for `{name}`")))?;
        let root = active_model
            .tables(&name)?
            .first()
            .copied()
            .ok_or_else(|| refused(format!("the root table of `{name}` is unavailable")))?;
        let mut cursor: Option<InvariantScanCursor> = None;
        loop {
            let rows = query_invariant_object_page(
                engine,
                &root.table,
                std::slice::from_ref(&name),
                cursor.as_ref(),
                500,
            )?;
            if rows.is_empty() {
                break;
            }
            for values in rows {
                let row = SqlRow(values);
                let (world, id): (String, String) = (row.get(0)?, row.get(1)?);
                cursor = Some(InvariantScanCursor {
                    world: world.clone(),
                    id: id.clone(),
                });
                if world != crate::MAIN_WORLD {
                    continue;
                }
                let Some(mut object) = reader.authoritative_object(&world, &name, &id)? else {
                    continue;
                };
                checked = checked.saturating_add(1);
                if checked > MAX_LAW_CHECKED_OBJECTS {
                    return Err(CellError::DefinitionLawUnbounded {
                        object_type: name.clone(),
                        limit: MAX_LAW_CHECKED_OBJECTS,
                    });
                }
                if !post_backfill {
                    overlay_candidate_object_values(
                        candidate,
                        candidate_catalog,
                        &name,
                        &mut object.values,
                    )?;
                }
                let subject = FactKey::new(&name, &id);
                let mut read =
                    |path: &ReadPath| linked_value(&reader, &world, &subject, &object.values, path);
                push_law_findings((&name, &id), laws, &mut read, &settings, &mut findings);
            }
        }
    }
    if findings.is_empty() {
        Ok(checked)
    } else {
        Err(CellError::DefinitionLawRefused { findings, checked })
    }
}
