//! Endorsement-boundary guard for [`super`]: a candidate set that adds a
//! `Norn.endorse` site (`Op::Endorse`, a new or renamed rule), grants a role
//! `norn.reveal` or `norn.declassify` on an `untrusted` marking (the authority
//! an endorsement is approved under), or drops an `untrusted` marking from an
//! object type or property widens what untrusted input may reach as trusted.
//! Each is a widening requiring approval. Removing a site, revoking a grant,
//! and adding an `untrusted` marking are not flagged.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::ArtifactEnvelope;
use norn_ir::access::{AccessCondition, extract_marking_rules};
use norn_ir::v2::label::grants_endorse;
use serde_json::Value;

use super::{Narrowing, payload_value, push_narrowing};

/// An object type, and one of its properties or `None` for the type itself.
type Member = (String, Option<String>);

/// Count each `Op::Endorse` rule found at any depth of `value`.
fn endorse_rules(value: &Value, out: &mut BTreeMap<String, usize>) {
    match value {
        Value::Object(map) => {
            if map.get("kind").and_then(Value::as_str) == Some("endorse")
                && map.get("value").is_some_and(Value::is_number)
                && let Some(rule) = map.get("rule").and_then(Value::as_str)
            {
                let count = out.entry(rule.to_owned()).or_default();
                *count = count.saturating_add(1);
            }
            map.values().for_each(|child| endorse_rules(child, out));
        }
        Value::Array(items) => items.iter().for_each(|child| endorse_rules(child, out)),
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }
}

/// Every artifact's endorsement rules, counted.
fn sites(artifacts: &[ArtifactEnvelope]) -> BTreeMap<String, BTreeMap<String, usize>> {
    let counted = |artifact: &ArtifactEnvelope| {
        let mut rules = BTreeMap::new();
        endorse_rules(&payload_value(artifact), &mut rules);
        (artifact.artifact_id.clone(), rules)
    };
    artifacts.iter().map(counted).collect()
}

/// Each `(policy, "role:action:marking")` grant that authorizes an endorse,
/// or the policy that does not decode.
fn grants(artifacts: &[ArtifactEnvelope]) -> Result<BTreeSet<(String, String)>, String> {
    let rules = extract_marking_rules(artifacts).map_err(|(policy, _)| policy.to_owned())?;
    let mut out = BTreeSet::new();
    for (policy, rule) in rules {
        let action = rule.actions.first().map_or("", String::as_str);
        let (mut roles, mut markings) = (Vec::new(), Vec::new());
        for condition in &rule.all_of {
            match condition {
                AccessCondition::Role(role) => roles.extend(role.any_of.iter().map(String::as_str)),
                AccessCondition::Marking(marking) => {
                    let untrusted = marking.any_of.iter().map(norn_ir::MarkingId::as_str);
                    markings.extend(untrusted.filter(|id| grants_endorse(id)));
                }
                AccessCondition::Rel(_)
                | AccessCondition::Context(_)
                | AccessCondition::Resource(_)
                | AccessCondition::Entitlement(_) => {}
            }
        }
        for (role, marking) in roles
            .iter()
            .flat_map(|r| markings.iter().map(move |m| (r, m)))
        {
            out.insert((policy.to_owned(), format!("{role}:{action}:{marking}")));
        }
    }
    Ok(out)
}

/// The `untrusted` markings of every object type and property, each property
/// with its type's, keyed by member with its declaring artifact.
fn untrusted_members(
    artifacts: &[ArtifactEnvelope],
) -> BTreeMap<Member, (String, BTreeSet<String>)> {
    let untrusted = |value: Option<&Value>| -> BTreeSet<String> {
        let ids = value.and_then(Value::as_array).into_iter().flatten();
        let ids = ids
            .filter_map(Value::as_str)
            .filter(|id| grants_endorse(id));
        ids.map(str::to_owned).collect()
    };
    let mut out = BTreeMap::new();
    for artifact in artifacts {
        let payload = payload_value(artifact);
        let Some(object) = payload.get("objectType") else {
            continue;
        };
        let Some(name) = object.get("name").and_then(Value::as_str) else {
            continue;
        };
        let own = untrusted(object.get("markings"));
        let properties = object.get("properties").and_then(Value::as_array);
        for property in properties.into_iter().flatten() {
            let Some(id) = property.get("id").and_then(Value::as_str) else {
                continue;
            };
            let mut markings = untrusted(property.get("markings"));
            markings.extend(own.iter().cloned());
            let member = (name.to_owned(), Some(id.to_owned()));
            out.insert(member, (artifact.artifact_id.clone(), markings));
        }
        out.insert((name.to_owned(), None), (artifact.artifact_id.clone(), own));
    }
    out
}

/// Flag every endorsement-boundary widening from `previous` to `candidate`.
pub(super) fn diff(
    previous: &[ArtifactEnvelope],
    candidate: &[ArtifactEnvelope],
    out: &mut Vec<Narrowing>,
) {
    sites_added(previous, candidate, out);
    grants_widened(previous, candidate, out);
    markings_dropped(previous, candidate, out);
}

/// An artifact with more `Norn.endorse` sites under a rule than before.
fn sites_added(
    previous: &[ArtifactEnvelope],
    candidate: &[ArtifactEnvelope],
    out: &mut Vec<Narrowing>,
) {
    let installed = sites(previous);
    for (artifact_id, rules) in sites(candidate) {
        let before = |rule: &String| installed.get(&artifact_id)?.get(rule).copied();
        let added: Vec<String> = rules
            .into_iter()
            .filter(|(rule, count)| *count > before(rule).unwrap_or(0))
            .map(|(rule, _)| rule)
            .collect();
        if !added.is_empty() {
            let detail = "new Norn.endorse boundary promotes untrusted input to trusted";
            push_narrowing(
                out,
                "endorse_site_added",
                &artifact_id,
                None,
                None,
                added,
                detail.to_owned(),
            );
        }
    }
}

/// A role newly granted reveal or declassify on an `untrusted` marking, or
/// a policy whose grants do not decode.
fn grants_widened(
    previous: &[ArtifactEnvelope],
    candidate: &[ArtifactEnvelope],
    out: &mut Vec<Narrowing>,
) {
    let widened = match (grants(previous), grants(candidate)) {
        (_, Err(policy)) => BTreeSet::from([(policy, "undecodable".to_owned())]),
        (Err(_), Ok(granted)) => granted,
        (Ok(kept), Ok(granted)) => granted.difference(&kept).cloned().collect(),
    };
    let detail = "reveal or declassify granted on an untrusted marking authorizes Norn.endorse";
    for (policy, grant) in widened {
        let ids = vec![grant];
        push_narrowing(
            out,
            "endorse_grant_widened",
            &policy,
            None,
            None,
            ids,
            detail.to_owned(),
        );
    }
}

/// An object type or property that keeps existing but loses an `untrusted`
/// marking.
fn markings_dropped(
    previous: &[ArtifactEnvelope],
    candidate: &[ArtifactEnvelope],
    out: &mut Vec<Narrowing>,
) {
    let kept = untrusted_members(candidate);
    for (member, (_, markings)) in untrusted_members(previous) {
        let Some((artifact_id, now)) = kept.get(&member) else {
            continue;
        };
        let dropped: Vec<String> = markings.difference(now).cloned().collect();
        if !dropped.is_empty() {
            let detail = "untrusted marking removed: untrusted input is read as trusted";
            let (object_type, property) = (Some(member.0.as_str()), member.1.as_deref());
            let kind = "untrusted_marking_removed";
            push_narrowing(
                out,
                kind,
                artifact_id,
                object_type,
                property,
                dropped,
                detail.to_owned(),
            );
        }
    }
}
