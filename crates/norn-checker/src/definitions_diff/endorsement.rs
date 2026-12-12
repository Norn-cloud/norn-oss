//! Endorsement-boundary guard for [`super`]: a candidate set that adds a
//! `Norn.endorse` site (`Op::Endorse`, a new or renamed rule), grants a role
//! `norn.reveal` or `norn.declassify` on an `untrusted` marking (the authority
//! an endorsement is approved under), or drops an `untrusted` marking from an
//! object type or property widens what untrusted input may reach as trusted.
//! Each is a widening requiring approval. Removing a site, revoking a grant,
//! and adding an `untrusted` marking are not flagged.

use std::collections::{BTreeMap, BTreeSet};

use super::{Narrowing, push_narrowing};
use crate::v2_ext::action_endorsements;
use norn_ir::ArtifactEnvelope;
use norn_ir::access::{AccessCondition, extract_marking_rules};
use norn_ir::v2::label::grants_endorse;

/// Each `(policy, "role:action:marking")` grant that authorizes an endorse,
/// or the policy that does not decode.
fn grants(artifacts: &[ArtifactEnvelope]) -> Result<BTreeSet<(String, String)>, String> {
    let permissions = extract_marking_rules(artifacts).map_err(|(policy, _)| policy.to_owned())?;
    let mut out = BTreeSet::new();
    let identities: BTreeMap<_, _> = artifacts
        .iter()
        .filter_map(|artifact| {
            let norn_ir::ArtifactPayload::Policy(payload) = &artifact.payload else {
                return None;
            };
            Some((
                artifact.artifact_id.as_str(),
                payload.policy_id.as_value()?.as_string()?,
            ))
        })
        .collect();
    for (policy, rule) in permissions {
        let identity = identities.get(policy).ok_or_else(|| policy.to_owned())?;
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
            out.insert((
                policy.to_owned(),
                format!("{identity}:{role}:{action}:{marking}"),
            ));
        }
    }
    Ok(out)
}

/// Flag every endorsement-boundary widening from `previous` to `candidate`.
pub(super) fn diff(
    previous: &[ArtifactEnvelope],
    candidate: &[ArtifactEnvelope],
    out: &mut Vec<Narrowing>,
) {
    sites_added(previous, candidate, out);
    grants_widened(previous, candidate, out);
}

/// Compare approved sites including their source, destination and policy.
fn sites_added(
    previous: &[ArtifactEnvelope],
    candidate: &[ArtifactEnvelope],
    out: &mut Vec<Narrowing>,
) {
    let before = action_endorsements(previous);
    let installed: BTreeMap<_, _> = before.iter().map(|site| (site.location(), site)).collect();
    for added in action_endorsements(candidate) {
        if installed.get(&added.location()).copied() != Some(&added) {
            let detail = format!(
                "{} endorses {:?} at {} under {}",
                added.rule_id, added.operand, added.pointer, added.policy_id
            );
            push_narrowing(
                out,
                "endorse_site_added",
                &added.artifact_id,
                None,
                None,
                vec![added.site.rule],
                detail,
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

/// Compare effective declarations after inheritance and computed-input closure.
pub(super) fn markings_dropped(
    artifact_id: &str,
    name: &str,
    property: Option<&str>,
    old: &[norn_ir::MarkingId],
    new: &[norn_ir::MarkingId],
    out: &mut Vec<Narrowing>,
) {
    let retained: BTreeSet<_> = new.iter().collect();
    let before: BTreeSet<_> = old
        .iter()
        .filter(|id| grants_endorse(id.as_str()))
        .collect();
    let dropped: Vec<_> = before
        .difference(&retained)
        .map(|id| id.as_str().to_owned())
        .collect();
    if !dropped.is_empty() {
        push_narrowing(
            out,
            "untrusted_marking_removed",
            artifact_id,
            Some(name),
            property,
            dropped,
            "effective untrusted marking removed".to_owned(),
        );
    }
}
