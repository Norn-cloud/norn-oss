//! HOST-INSTALL-LIVE-V2-1: an install rechecks the live main-world objects
//! of every type whose `norn.v2/1.0.0` write laws (invariants, laws and
//! ledger laws) or declaration the candidate changes, under the candidate's
//! v2 laws, on the migration candidate's view of each object (its values
//! overlaid with the defaults the migration will materialize, and the links
//! the store holds). Each law is evaluated by the kernel exactly as a v2
//! commit's post-state law check evaluates it, its setting reads answered by
//! the candidate's settings as of the install's date in the type's declared
//! IANA timezone (UTC by default); a type whose laws read a setting is
//! rechecked whenever the settings or its timezone change. A violated law,
//! one that cannot be evaluated on an object, or one with no trigger alias to
//! evaluate it under, refuses the install, as a v1 governing law does.
//! Returns how many objects were evaluated.

use norn_ir::RuntimeValue;
use norn_ir::v2::core::{ReadPath, RulePayloadV3};
use norn_kernel::FactKey;
use norn_kernel::action_commit::v2_row_laws::{
    RowRead, RowSettings, evaluate_row_law, reads_settings,
};
use norn_kernel::governing_laws::LinkTargets as _;

use norn_checker::EffectiveCatalog;

use super::{
    InvariantScanCursor, MAX_LAW_CHECKED_OBJECTS, overlay_candidate_object_values,
    query_invariant_object_page, refused,
};
use crate::engine::{SqlEngine, SqlRow};
use crate::error::{CellError, DefinitionLawFinding};
use crate::link_laws::CurrentLinks;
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
        let mut links = CurrentLinks {
            reader,
            world,
            subject: at.0.clone(),
        };
        match links.target(hop.as_str()).map_err(|e| e.to_string())? {
            Some(target) => at = (target.key, target.values),
            None => return Ok(None),
        }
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

pub(crate) fn validate_candidate_v2_laws<E: SqlEngine>(
    engine: &E,
    previous: &Model,
    candidate: &Model,
    (previous_set, candidate_set): (Option<&str>, &str),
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
                        engine,
                        previous,
                        candidate,
                        candidate_catalog,
                        &world,
                        &id,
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
