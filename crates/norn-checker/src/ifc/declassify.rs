//! Static validation of explicit action declassification contracts.
//!
//! An Action may declare explicit `High -> Low` declassification for direct
//! data flows through `extensions["norn.ifc.declassification/1.0.0"]`.
//! Contracts are admitted only when the action is ledgered with an explicit
//! audit category, access-gated, tenant-scoped, justified, and releases only
//! declared non-resident (`!local_only`) markings on real sinks. Implicit
//! control-flow (`action.pc`) dependencies are never declassifiable.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::{ActionRoot, ArtifactEnvelope, MarkingId};
use serde::Deserialize;

use super::ClassificationLabel;
use super::analysis::{Markings, finding, lattice};
use crate::Diagnostic;

/// Extension slot carrying an action's explicit static declassification contract.
pub const DECLASSIFICATION_SLOT: &str = "norn.ifc.declassification/1.0.0";

const SLOT_PREFIX: &str = "norn.ifc.declassification/";
const SLOT_POINTER: &str = "/payload/extensions/norn.ifc.declassification~11.0.0";

/// Explicit static declassification contract on an Action artifact.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeclassificationContract {
    /// Non-empty audit justification for the declared write-down.
    pub justification: String,
    /// Sink-scoped marking releases permitted for explicit data flows.
    pub rules: Vec<DeclassificationRule>,
}

/// One sink-scoped marking release from `from_markings` toward `to_markings`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeclassificationRule {
    /// Exact JSON pointer of the sink inside `/payload/...`.
    pub sink: String,
    /// Declared non-resident source markings released at this sink.
    pub from_markings: Vec<String>,
    /// Declared destination markings required at this sink (empty means public).
    #[serde(default)]
    pub to_markings: Vec<String>,
}

/// Validated declassification waiver for one analyzed sink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ApprovedSinkRelease {
    pub(super) released: BTreeSet<String>,
    pub(super) target: ClassificationLabel,
    pub(super) pointer: String,
}

/// Result of statically validating an action's optional declassification contract.
#[derive(Debug, Default)]
pub(super) struct ValidatedDeclassifications {
    pub(super) diagnostics: Vec<Diagnostic>,
    pub(super) by_sink: BTreeMap<String, ApprovedSinkRelease>,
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
    let contract: DeclassificationContract =
        match serde_json::to_value(raw).and_then(serde_json::from_value) {
            Ok(contract) => contract,
            Err(error) => {
                result.diagnostics.push(finding(
                    artifact,
                    SLOT_POINTER,
                    format!("Invalid declassification contract: {error}."),
                ));
                return result;
            }
        };
    let action_audited = check_action_audit(artifact, action, &contract, &mut result.diagnostics);
    if contract.rules.is_empty() {
        result.diagnostics.push(finding(
            artifact,
            &format!("{SLOT_POINTER}/rules"),
            "Declassification contract must declare at least one sink-scoped rule.".to_owned(),
        ));
        return result;
    }
    for (index, rule) in contract.rules.iter().enumerate() {
        validate_rule(artifact, rule, index, action_audited, markings, &mut result);
    }
    result
}

fn check_action_audit(
    artifact: &ArtifactEnvelope,
    action: &ActionRoot,
    contract: &DeclassificationContract,
    diagnostics: &mut Vec<Diagnostic>,
) -> bool {
    let mut audited = true;
    if !action.ledgered.appends_event() {
        audited = false;
        diagnostics.push(finding(
            artifact,
            "/payload/ledgered",
            "Declassification action must append a ledger audit event (`ledgered: true`)."
                .to_owned(),
        ));
    }
    if action
        .ledger_category
        .as_deref()
        .is_none_or(|category| category.trim().is_empty())
    {
        audited = false;
        diagnostics.push(finding(
            artifact,
            "/payload/ledgerCategory",
            "Declassification action must set a non-empty `ledgerCategory` for auditability."
                .to_owned(),
        ));
    }
    if action.access.is_none() {
        audited = false;
        diagnostics.push(finding(
            artifact,
            "/payload/access",
            "Declassification action must bind an explicit access policy (`access`).".to_owned(),
        ));
    }
    if action.scope_required.is_empty()
        || action
            .scope_required
            .iter()
            .any(|dimension| dimension.trim().is_empty())
    {
        audited = false;
        diagnostics.push(finding(
            artifact,
            "/payload/scopeRequired",
            "Declassification action must declare non-empty tenant `scopeRequired` dimensions."
                .to_owned(),
        ));
    }
    if contract.justification.trim().is_empty() {
        audited = false;
        diagnostics.push(finding(
            artifact,
            &format!("{SLOT_POINTER}/justification"),
            "Declassification contract requires a non-empty audit `justification`.".to_owned(),
        ));
    }
    audited
}

fn validate_rule(
    artifact: &ArtifactEnvelope,
    rule: &DeclassificationRule,
    index: usize,
    action_audited: bool,
    markings: &Markings,
    result: &mut ValidatedDeclassifications,
) {
    let rule_pointer = format!("{SLOT_POINTER}/rules/{index}");
    let mut rule_valid = action_audited;
    if !rule.sink.starts_with("/payload/") || rule.sink.trim() != rule.sink {
        rule_valid = false;
        result.diagnostics.push(finding(
            artifact,
            &format!("{rule_pointer}/sink"),
            "Declassification rule `sink` must be an exact `/payload/...` JSON pointer.".to_owned(),
        ));
    }
    if rule.from_markings.is_empty() {
        rule_valid = false;
        result.diagnostics.push(finding(
            artifact,
            &format!("{rule_pointer}/fromMarkings"),
            "Declassification rule must name at least one source marking in `fromMarkings`."
                .to_owned(),
        ));
    }
    let released = validate_from_markings(
        artifact,
        &rule.from_markings,
        &rule_pointer,
        markings,
        &mut rule_valid,
        &mut result.diagnostics,
    );
    let to_ids = validate_to_markings(
        artifact,
        &rule.to_markings,
        &rule_pointer,
        markings,
        &mut rule_valid,
        &mut result.diagnostics,
    );
    let Some(target) = lattice(markings, to_ids) else {
        return;
    };
    if !rule_valid {
        return;
    }
    if result.by_sink.contains_key(&rule.sink) {
        result.diagnostics.push(finding(
            artifact,
            &format!("{rule_pointer}/sink"),
            format!("Duplicate declassification rule for sink `{}`.", rule.sink),
        ));
        return;
    }
    result.by_sink.insert(
        rule.sink.clone(),
        ApprovedSinkRelease {
            released,
            target,
            pointer: rule_pointer,
        },
    );
}

fn validate_from_markings(
    artifact: &ArtifactEnvelope,
    from_markings: &[String],
    rule_pointer: &str,
    markings: &Markings,
    rule_valid: &mut bool,
    diagnostics: &mut Vec<Diagnostic>,
) -> BTreeSet<String> {
    let mut released = BTreeSet::new();
    for (marking_index, id) in from_markings.iter().enumerate() {
        let pointer = format!("{rule_pointer}/fromMarkings/{marking_index}");
        if !released.insert(id.clone()) {
            *rule_valid = false;
            diagnostics.push(finding(
                artifact,
                &pointer,
                format!("Duplicate source marking `{id}` in declassification rule."),
            ));
            continue;
        }
        let Some(marking) = markings.get(&MarkingId(id.clone())) else {
            *rule_valid = false;
            diagnostics.push(finding(
                artifact,
                &pointer,
                format!("Declassification source marking `{id}` is not in the admitted catalog."),
            ));
            continue;
        };
        if ClassificationLabel::from_marking(marking).local_only() {
            *rule_valid = false;
            diagnostics.push(finding(
                artifact,
                &pointer,
                format!("Cell-resident `local_only` marking `{id}` cannot be declassified."),
            ));
        }
    }
    released
}

fn validate_to_markings(
    artifact: &ArtifactEnvelope,
    to_markings: &[String],
    rule_pointer: &str,
    markings: &Markings,
    rule_valid: &mut bool,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<MarkingId> {
    let mut to_ids = Vec::with_capacity(to_markings.len());
    let mut seen_to = BTreeSet::new();
    for (marking_index, id) in to_markings.iter().enumerate() {
        let pointer = format!("{rule_pointer}/toMarkings/{marking_index}");
        if !seen_to.insert(id.as_str()) {
            *rule_valid = false;
            diagnostics.push(finding(
                artifact,
                &pointer,
                format!("Duplicate destination marking `{id}` in declassification rule."),
            ));
            continue;
        }
        if !markings.contains_key(&MarkingId(id.clone())) {
            *rule_valid = false;
            diagnostics.push(finding(
                artifact,
                &pointer,
                format!("Declassification target marking `{id}` is not in the admitted catalog."),
            ));
            continue;
        }
        to_ids.push(MarkingId(id.clone()));
    }
    to_ids
}
