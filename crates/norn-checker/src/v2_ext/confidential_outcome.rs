use std::collections::{BTreeMap, BTreeSet};

use norn_ir::MarkingId;
use norn_ir::v2::core::ReadPath;
use norn_ir::v2::label::{IntegrityLevel, LabelExpr, LabelSet};
use norn_ir::v2::proof::DiagnosticWitness as FlowWitness;
use serde_json::Value;

use super::flow_text::{blame, release};
use super::{Program, SLOT, Sink, Site, World, array, at, codes, strings};

#[derive(Default)]
pub(super) struct ActionIfc {
    pub(super) deciders: Vec<LabelExpr>,
    pub(super) commit_floor: LabelSet,
    pub(super) untrusted_decider: bool,
}

pub(super) fn add_link_deciders(world: &World, laws: &[(String, LabelSet)], state: &mut ActionIfc) {
    for (_, label) in laws {
        state.commit_floor = world.catalog.join(&state.commit_floor, label);
        let source = LabelExpr::Static {
            label: label.clone(),
        };
        state.untrusted_decider |= world.untrusted(&source, &BTreeMap::new());
        state.deciders.push(source);
    }
}

pub(super) fn resolve_sink(
    world: &World,
    site: &mut Site<'_>,
    pointer: &str,
    rule_id: &str,
    sink: &Sink,
    outcome: Option<&LabelSet>,
) -> Option<(String, String, LabelSet)> {
    match sink {
        Sink::Write {
            object_type,
            property,
            ..
        } => match world.sink(object_type, property) {
            Ok(label) => Some((object_type.clone(), property.clone(), label)),
            Err(reason) => {
                site.push(
                    codes::IFC_FLOW,
                    pointer,
                    format!("{rule_id} writes {object_type}.{property}, {reason}"),
                );
                None
            }
        },
        Sink::Refusal { code, member } => Some((
            code.clone(),
            member.clone(),
            outcome.cloned().unwrap_or_default(),
        )),
    }
}

pub(super) fn report_findings(
    world: &World,
    site: &mut Site<'_>,
    (program, rule_id, object_type, property): (&Program<'_>, &str, &str, &str),
    (schema, laws): (&BTreeMap<ReadPath, LabelSet>, &[(String, LabelSet)]),
    findings: Vec<FlowWitness>,
) {
    for finding in findings {
        let FlowWitness::IfcFlowPath { source, .. } = finding else {
            continue;
        };
        let clears = release(world.untrusted(&source, schema));
        let sink = match &program.sink {
            Sink::Write { .. } => format!("property {object_type}.{property}"),
            Sink::Refusal { .. } => format!("refusal {object_type} ({property})"),
        };
        site.push(
            codes::IFC_FLOW,
            &program.pointer,
            format!(
                "{rule_id}: {} flows into {sink} without an approved, audited {clears}",
                blame(&world.catalog, &source, laws)
            ),
        );
    }
}

pub(super) fn resolve(
    world: &World,
    site: &mut Site<'_>,
    action_id: &str,
    action: &Value,
) -> Result<Option<LabelSet>, ()> {
    let Some(raw) = action.get("confidentialOutcome") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(None);
    }
    let pointer = format!("{SLOT}/action/confidentialOutcome");
    let Some(items) = raw.as_array() else {
        site.push(
            codes::IFC_FLOW,
            &pointer,
            format!("{action_id}: confidentialOutcome must be an array of marking ids"),
        );
        return Err(());
    };
    if items.is_empty() {
        site.push(
            codes::IFC_FLOW,
            &pointer,
            format!(
                "{action_id}: confidentialOutcome must carry at least one non-public marking; omit it for a public outcome"
            ),
        );
        return Err(());
    }
    if items
        .iter()
        .any(|item| item.as_str().is_none_or(|id| id.trim().is_empty()))
    {
        site.push(
            codes::IFC_FLOW,
            &pointer,
            format!("{action_id}: confidentialOutcome entries must be non-empty marking ids"),
        );
        return Err(());
    }
    let label = match world.marked(&strings(raw).into_iter().map(MarkingId).collect()) {
        Ok(label) => label,
        Err(reason) => {
            site.push(
                codes::IFC_FLOW,
                &pointer,
                format!("{action_id}: confidentialOutcome {reason}"),
            );
            return Err(());
        }
    };
    if matches!(label.integrity, IntegrityLevel::Untrusted) {
        site.push(
            codes::IFC_FLOW,
            &pointer,
            format!(
                "{action_id}: confidentialOutcome cannot include untrusted markings; endorse untrusted sources with Norn.endorse first"
            ),
        );
        return Err(());
    }
    if world.catalog.flows_to(&label, &LabelSet::default()) {
        site.push(
            codes::IFC_FLOW,
            &pointer,
            format!("{action_id}: confidentialOutcome must carry at least one non-public marking"),
        );
        return Err(());
    }
    Ok(Some(label))
}

pub(super) struct CommitDecision<'a> {
    pub(super) action_id: &'a str,
    pub(super) ext: &'a Value,
    pub(super) action: &'a Value,
    pub(super) aliases: &'a BTreeMap<String, String>,
    pub(super) l_out: &'a LabelSet,
    pub(super) commit_floor: &'a LabelSet,
    pub(super) deciders: Vec<LabelExpr>,
    pub(super) untrusted_decider: bool,
    pub(super) laws: &'a [(String, LabelSet)],
}

pub(super) fn check_action(world: &World, site: &mut Site<'_>, decision: CommitDecision<'_>) {
    let CommitDecision {
        action_id,
        ext,
        action,
        aliases,
        l_out,
        commit_floor,
        deciders,
        untrusted_decider,
        laws,
    } = decision;
    if !world.catalog.flows_to(commit_floor, l_out) {
        let decider = LabelExpr::Join { parts: deciders };
        let named = blame(&world.catalog, &decider, laws);
        let clears = release(untrusted_decider);
        let msg = if untrusted_decider {
            format!(
                "{action_id}: whether it commits or refuses depends on {named}, which is untrusted and cannot enter confidentialOutcome without {clears}"
            )
        } else {
            format!(
                "{action_id}: whether it commits or refuses depends on {named}, which exceeds confidentialOutcome; widen confidentialOutcome or {clears} it first"
            )
        };
        site.push(codes::IFC_FLOW, &format!("{SLOT}/action"), msg);
    }
    check_egress(site, action_id, ext, action);
    check_writes(world, site, action_id, action, l_out);
    check_bindings(world, site, action_id, action);
    check_relations(world, site, action_id, action, aliases, l_out);
    check_comparisons(world, site, (action_id, ext, action), aliases);
}

fn check_egress(site: &mut Site<'_>, action_id: &str, ext: &Value, action: &Value) {
    if !array(at(action, "/commands")).is_empty() || !array(at(ext, "/commands")).is_empty() {
        site.push(
            codes::IFC_FLOW,
            &format!("{SLOT}/action/commands"),
            format!(
                "{action_id}: confidential outcome cannot emit external commands whose execution depends on the marked branch"
            ),
        );
    }
    if !array(at(action, "/timers")).is_empty() || !array(at(ext, "/timers")).is_empty() {
        site.push(
            codes::IFC_FLOW,
            &format!("{SLOT}/action/timers"),
            format!(
                "{action_id}: confidential outcome cannot schedule timers whose execution depends on the marked branch"
            ),
        );
    }
    if !at(action, "/acceptReceipt").is_null() {
        site.push(
            codes::IFC_FLOW,
            &format!("{SLOT}/action/acceptReceipt"),
            format!(
                "{action_id}: confidential outcome cannot consume an external receipt on the marked branch"
            ),
        );
    }
    if array(at(ext, "/quantityEffects"))
        .iter()
        .any(|entry| !at(entry, "/template").is_null())
    {
        site.push(
            codes::IFC_FLOW,
            &format!("{SLOT}/quantityEffects"),
            format!(
                "{action_id}: confidential outcome cannot post to an external quantity template on the marked branch"
            ),
        );
    }
}

fn check_writes(
    world: &World,
    site: &mut Site<'_>,
    action_id: &str,
    action: &Value,
    l_out: &LabelSet,
) {
    let mut checked_laws = BTreeSet::new();
    for (index, write) in array(at(action, "/writes")).iter().enumerate() {
        let object_type = at(write, "/objectType").as_str().unwrap_or_default();
        let property = at(write, "/property").as_str().unwrap_or_default();
        let pointer = format!("{SLOT}/action/writes/{index}/rule");
        if let Ok(sink) = world.sink(object_type, property)
            && !world.catalog.flows_to(l_out, &sink)
        {
            site.push(
                codes::IFC_FLOW,
                &pointer,
                format!(
                    "{action_id}: confidential outcome flows into property {object_type}.{property}, whose markings do not cover confidentialOutcome"
                ),
            );
        }
        if is_lifecycle_property(world, object_type, property)
            && !world
                .row(object_type)
                .is_ok_and(|row| world.catalog.flows_to(l_out, &row))
        {
            site.push(
                codes::IFC_FLOW,
                &pointer,
                format!(
                    "{action_id}: confidential outcome cannot trigger lifecycle transition on {object_type}.{property} unless {object_type} carries confidentialOutcome markings"
                ),
            );
        }
        if checked_laws.insert(object_type)
            && world
                .governed
                .get(object_type)
                .into_iter()
                .flatten()
                .any(|law| law.on_unknown_require_approval)
        {
            site.push(
                codes::IFC_FLOW,
                &pointer,
                format!(
                    "{action_id}: confidentialOutcome cannot write {object_type} while a governing law declares onUnknown: require_approval"
                ),
            );
        }
    }
}

fn check_bindings(world: &World, site: &mut Site<'_>, action_id: &str, action: &Value) {
    for (index, binding) in array(at(action, "/contract/bindings")).iter().enumerate() {
        let mode = at(binding, "/mode").as_str().unwrap_or_default();
        if mode == "pin" {
            continue;
        }
        let object_type = at(binding, "/objectType").as_str().unwrap_or_default();
        let pointer = format!("{SLOT}/action/contract/bindings/{index}");
        site.push(
            codes::IFC_FLOW,
            &pointer,
            format!(
                "{action_id}: confidentialOutcome only permits pin bindings on existing rows; {mode} binding on {object_type} exposes a claim or existence oracle across commit and refusal"
            ),
        );
        if mode == "produce" && has_naming_series(world, object_type) {
            site.push(
                codes::IFC_FLOW,
                &pointer,
                format!(
                    "{action_id}: confidential outcome cannot produce {object_type} with a namingSeries counter"
                ),
            );
        }
    }
}

fn check_relations(
    world: &World,
    site: &mut Site<'_>,
    action_id: &str,
    action: &Value,
    aliases: &BTreeMap<String, String>,
    l_out: &LabelSet,
) {
    for (index, link) in array(at(action, "/linkWrites")).iter().enumerate() {
        let source = at(link, "/objectType").as_str().unwrap_or_default();
        let target = at(link, "/targetType").as_str().unwrap_or_default();
        site.push(
            codes::IFC_FLOW,
            &format!("{SLOT}/action/linkWrites/{index}"),
            format!(
                "{action_id}: confidentialOutcome cannot write link between {source} and {target} because commit and refusal link footprints would diverge"
            ),
        );
    }
    for (index, owned) in array(at(action, "/ownedRows")).iter().enumerate() {
        let parent = at(owned, "/binding")
            .as_str()
            .and_then(|name| aliases.get(name))
            .map_or("", String::as_str);
        let child = at(owned, "/childType").as_str().unwrap_or_default();
        site.push(
            codes::IFC_FLOW,
            &format!("{SLOT}/action/ownedRows/{index}"),
            format!(
                "{action_id}: confidentialOutcome cannot mutate ownedRows ({parent} -> {child}) because commit and refusal row footprints would diverge"
            ),
        );
    }
    for (index, transfer) in array(at(action, "/transfers")).iter().enumerate() {
        let prop = at(transfer, "/property").as_str().unwrap_or_default();
        for side in ["/from", "/to"] {
            let ty = at(transfer, side)
                .as_str()
                .and_then(|name| aliases.get(name))
                .map_or("", String::as_str);
            if !world
                .sink(ty, prop)
                .is_ok_and(|sink| world.catalog.flows_to(l_out, &sink))
            {
                site.push(
                    codes::IFC_FLOW,
                    &format!("{SLOT}/action/transfers/{index}"),
                    format!(
                        "{action_id}: confidential outcome transfer property {ty}.{prop} does not cover confidentialOutcome"
                    ),
                );
            }
        }
    }
}

fn check_comparisons(
    world: &World,
    site: &mut Site<'_>,
    (action_id, ext, action): (&str, &Value, &Value),
    aliases: &BTreeMap<String, String>,
) {
    for rule in ["unique", "noOverlap"] {
        if !array(at(ext, &format!("/{rule}"))).is_empty() {
            site.push(
                codes::IFC_FLOW,
                &format!("{SLOT}/{rule}"),
                format!(
                    "{action_id}: confidentialOutcome cannot be combined with {rule}, because the rule reads other records"
                ),
            );
        }
    }
    let sides = array(at(action, "/transfers"))
        .iter()
        .flat_map(|transfer| ["/from", "/to"].map(|side| at(transfer, side)));
    let written: BTreeSet<&str> = array(at(action, "/writes"))
        .iter()
        .map(|write| at(write, "/binding"))
        .chain(sides)
        .filter_map(Value::as_str)
        .filter_map(|name| aliases.get(name))
        .map(String::as_str)
        .collect();
    for object_type in written
        .into_iter()
        .filter(|object_type| world.compared.contains(*object_type))
    {
        site.push(
            codes::IFC_FLOW,
            &format!("{SLOT}/action/writes"),
            format!(
                "{action_id}: confidentialOutcome cannot write {object_type}, because its noOverlap rule reads other records"
            ),
        );
    }
}

pub(super) fn is_lifecycle_property(world: &World, object_type: &str, property: &str) -> bool {
    let Some(object) = world.objects.get(object_type) else {
        return false;
    };
    if !at(object, "/lifecycle").is_null()
        && at(object, "/lifecycle/property")
            .as_str()
            .unwrap_or("status")
            == property
    {
        return true;
    }
    array(at(object, "/lifecycles"))
        .iter()
        .any(|lc| at(lc, "/property").as_str() == Some(property))
}

pub(super) fn has_naming_series(world: &World, object_type: &str) -> bool {
    world.objects.get(object_type).is_some_and(|object| {
        !at(object, "/namingSeries").is_null()
            || array(at(object, "/identity"))
                .iter()
                .any(|spec| !at(spec, "/namingSeries").is_null())
    })
}
