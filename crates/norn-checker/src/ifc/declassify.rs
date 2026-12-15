//! Static validation of explicit action declassification contracts.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ActionRoot, ArtifactEnvelope, JsonValue, MarkingId};

use super::ClassificationLabel;
use super::analysis::{Markings, finding, lattice};
use crate::Diagnostic;

/// Extension slot carrying an action's explicit static declassification contract.
pub const DECLASSIFICATION_SLOT: &str = "norn.ifc.declassification/1.0.0";

const SLOT_PREFIX: &str = "norn.ifc.declassification/";
const SLOT_POINTER: &str = "/payload/extensions/norn.ifc.declassification~11.0.0";

/// Explicit static declassification contract on an Action artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclassificationContract {
    /// Non-empty audit justification for the declared write-down.
    pub justification: String,
    /// Sink-scoped marking releases permitted for explicit data flows.
    pub rules: Vec<DeclassificationRule>,
}

/// One sink-scoped marking release from `from_markings` toward `to_markings`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclassificationRule {
    /// Exact JSON pointer of the sink inside `/payload/...`.
    pub sink: String,
    /// Declared non-resident source markings released at this sink.
    pub from_markings: Vec<String>,
    /// Declared destination markings required at this sink (empty means public).
    pub to_markings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ApprovedSinkRelease {
    pub(super) released: BTreeSet<String>,
    pub(super) target: ClassificationLabel,
    pub(super) pointer: String,
}

#[derive(Debug, Default)]
pub(super) struct ValidatedDeclassifications {
    pub(super) diagnostics: Vec<Diagnostic>,
    pub(super) by_sink: BTreeMap<String, ApprovedSinkRelease>,
}

fn parse_string_list(value: &JsonValue, field: &str) -> Result<Vec<String>, String> {
    value
        .as_array()
        .ok_or_else(|| format!("expected array for `{field}`"))?
        .iter()
        .map(|item| {
            item.as_string()
                .map(str::to_owned)
                .ok_or_else(|| format!("expected string element in `{field}`"))
        })
        .collect()
}

fn is_allowed(allowed: &[&str], key: &str) -> bool {
    allowed.contains(&key)
}

fn reject_unknown(
    obj: &BTreeMap<String, JsonValue>,
    allowed: &[&str],
    kind: &str,
) -> Result<(), String> {
    for key in obj.keys() {
        if !is_allowed(allowed, key) {
            return Err(format!("unknown field `{key}` in {kind}"));
        }
    }
    Ok(())
}

fn parse_rule(raw: &JsonValue) -> Result<DeclassificationRule, String> {
    let obj = raw.as_object().ok_or("expected rule object")?;
    reject_unknown(
        obj,
        &["sink", "fromMarkings", "toMarkings"],
        "declassification rule",
    )?;
    let sink = obj
        .get("sink")
        .and_then(JsonValue::as_string)
        .ok_or("missing string field `sink`")?
        .to_owned();
    let from_markings = obj
        .get("fromMarkings")
        .ok_or_else(|| "missing field `fromMarkings`".to_owned())
        .and_then(|v| parse_string_list(v, "fromMarkings"))?;
    let to_markings = obj
        .get("toMarkings")
        .map_or_else(|| Ok(Vec::new()), |v| parse_string_list(v, "toMarkings"))?;
    Ok(DeclassificationRule {
        sink,
        from_markings,
        to_markings,
    })
}

fn parse_contract(raw: &JsonValue) -> Result<DeclassificationContract, String> {
    let obj = raw
        .as_object()
        .ok_or("expected declassification contract object")?;
    reject_unknown(
        obj,
        &["justification", "rules"],
        "declassification contract",
    )?;
    let justification = obj
        .get("justification")
        .and_then(JsonValue::as_string)
        .ok_or("missing string field `justification`")?
        .to_owned();
    let rules = obj
        .get("rules")
        .and_then(JsonValue::as_array)
        .ok_or("missing array field `rules`")?
        .iter()
        .map(parse_rule)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(DeclassificationContract {
        justification,
        rules,
    })
}

pub(super) fn validate(
    artifact: &ArtifactEnvelope,
    action: &ActionRoot,
    markings: &Markings,
) -> ValidatedDeclassifications {
    let mut result = ValidatedDeclassifications::default();
    let Some(extensions) = &action.extensions else {
        return result;
    };
    for key in extensions.keys() {
        if key.starts_with(SLOT_PREFIX) && key != DECLASSIFICATION_SLOT {
            result.diagnostics.push(finding(
                artifact,
                "/payload/extensions",
                format!(
                    "Unsupported declassification `{key}`; expected `{DECLASSIFICATION_SLOT}`."
                ),
            ));
        }
    }
    let Some(raw) = extensions.get(DECLASSIFICATION_SLOT) else {
        return result;
    };
    let contract = match parse_contract(raw) {
        Ok(c) => c,
        Err(error) => {
            result.diagnostics.push(finding(
                artifact,
                SLOT_POINTER,
                format!("Invalid declassification contract: {error}."),
            ));
            return result;
        }
    };
    let audited = check_action_audit(artifact, action, &contract, &mut result.diagnostics);
    if contract.rules.is_empty() {
        result.diagnostics.push(finding(
            artifact,
            &format!("{SLOT_POINTER}/rules"),
            "Declassification contract must declare at least one sink-scoped rule.".to_owned(),
        ));
        return result;
    }
    for (index, rule) in contract.rules.iter().enumerate() {
        validate_rule(artifact, rule, index, audited, markings, &mut result);
    }
    result
}

fn check_action_audit(
    artifact: &ArtifactEnvelope,
    action: &ActionRoot,
    contract: &DeclassificationContract,
    diagnostics: &mut Vec<Diagnostic>,
) -> bool {
    let checks: [(bool, String, &str); 5] = [
        (
            action.ledgered.appends_event(),
            "/payload/ledgered".into(),
            "Declassification action must append a ledger audit event (`ledgered: true`).",
        ),
        (
            action
                .ledger_category
                .as_deref()
                .is_some_and(|c| !c.trim().is_empty()),
            "/payload/ledgerCategory".into(),
            "Declassification action must set a non-empty `ledgerCategory` for auditability.",
        ),
        (
            action.access.is_some(),
            "/payload/access".into(),
            "Declassification action must bind an explicit access policy (`access`).",
        ),
        (
            !action.scope_required.is_empty()
                && action.scope_required.iter().all(|d| !d.trim().is_empty()),
            "/payload/scopeRequired".into(),
            "Declassification action must declare non-empty tenant `scopeRequired` dimensions.",
        ),
        (
            !contract.justification.trim().is_empty(),
            format!("{SLOT_POINTER}/justification"),
            "Declassification contract requires a non-empty audit `justification`.",
        ),
    ];
    let mut audited = true;
    for (ok, pointer, msg) in checks {
        if !ok {
            audited = false;
            diagnostics.push(finding(artifact, &pointer, msg.to_owned()));
        }
    }
    audited
}

#[derive(Clone, Copy)]
enum Direction {
    Source,
    Target,
}

fn validate_rule(
    artifact: &ArtifactEnvelope,
    rule: &DeclassificationRule,
    index: usize,
    action_audited: bool,
    markings: &Markings,
    result: &mut ValidatedDeclassifications,
) {
    let rule_ptr = format!("{SLOT_POINTER}/rules/{index}");
    let mut valid = action_audited;
    if !rule.sink.starts_with("/payload/") || rule.sink.trim() != rule.sink {
        valid = false;
        result.diagnostics.push(finding(
            artifact,
            &format!("{rule_ptr}/sink"),
            "Declassification rule `sink` must be an exact `/payload/...` JSON pointer.".to_owned(),
        ));
    }
    if rule.from_markings.is_empty() {
        valid = false;
        result.diagnostics.push(finding(
            artifact,
            &format!("{rule_ptr}/fromMarkings"),
            "Declassification rule must name at least one source marking in `fromMarkings`."
                .to_owned(),
        ));
    }
    let released = validate_markings(
        artifact,
        &rule.from_markings,
        &rule_ptr,
        Direction::Source,
        markings,
        &mut valid,
        &mut result.diagnostics,
    );
    let to_ids = validate_markings(
        artifact,
        &rule.to_markings,
        &rule_ptr,
        Direction::Target,
        markings,
        &mut valid,
        &mut result.diagnostics,
    );
    let Some(target) = lattice(markings, to_ids.into_iter().map(MarkingId)) else {
        return;
    };
    if !valid {
        return;
    }
    if result.by_sink.contains_key(&rule.sink) {
        result.diagnostics.push(finding(
            artifact,
            &format!("{rule_ptr}/sink"),
            format!("Duplicate declassification rule for sink `{}`.", rule.sink),
        ));
        return;
    }
    result.by_sink.insert(
        rule.sink.clone(),
        ApprovedSinkRelease {
            released,
            target,
            pointer: rule_ptr,
        },
    );
}

fn validate_markings(
    artifact: &ArtifactEnvelope,
    list: &[String],
    rule_ptr: &str,
    dir: Direction,
    markings: &Markings,
    valid: &mut bool,
    diagnostics: &mut Vec<Diagnostic>,
) -> BTreeSet<String> {
    let (field, dup_kind, missing_kind) = match dir {
        Direction::Source => ("fromMarkings", "source", "source"),
        Direction::Target => ("toMarkings", "destination", "target"),
    };
    let mut seen = BTreeSet::new();
    for (idx, id) in list.iter().enumerate() {
        let ptr = format!("{rule_ptr}/{field}/{idx}");
        if !seen.insert(id.clone()) {
            *valid = false;
            diagnostics.push(finding(
                artifact,
                &ptr,
                format!("Duplicate {dup_kind} marking `{id}` in declassification rule."),
            ));
            continue;
        }
        let Some(marking) = markings.get(&MarkingId(id.clone())) else {
            *valid = false;
            diagnostics.push(finding(
                artifact,
                &ptr,
                format!(
                    "Declassification {missing_kind} marking `{id}` is not in the admitted catalog."
                ),
            ));
            continue;
        };
        if matches!(dir, Direction::Source)
            && ClassificationLabel::from_marking(marking).local_only()
        {
            *valid = false;
            diagnostics.push(finding(
                artifact,
                &ptr,
                format!("Cell-resident `local_only` marking `{id}` cannot be declassified."),
            ));
        }
    }
    seen
}
