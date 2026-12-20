use std::collections::{BTreeMap, BTreeSet};

use norn_ir::canonical::domain_hash_hex;
use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::decision::CountEligibility;

use super::super::host_failure;
use super::{
    ActionCall, ActionRefusal, Bound, CellHost, FactExpectation, FactKey, JsonObject, Refused,
    V2AttemptContext, V2Policy, mandate::text, unwired,
};

pub(super) fn binding<'a, X>(
    policy: &V2Policy,
    scope: &BTreeMap<String, String>,
    actor: &str,
    written: impl Iterator<Item = &'a FactKey>,
) -> Result<Option<String>, Refused<X>> {
    if policy.count_owners.is_empty() {
        return Ok(None);
    }
    let keys: BTreeSet<_> = written
        .filter(|key| policy.count_owners.contains_key(&key.object_type))
        .collect();
    if keys.is_empty() {
        return Ok(None);
    }
    let grants: Vec<_> = keys
        .into_iter()
        .filter_map(|key| {
            policy
                .count_owners
                .get(&key.object_type)
                .map(|owner| (key, owner))
        })
        .collect();
    domain_hash_hex(b"norn.count.grant-issued.v1\0", &(scope, actor, grants))
        .map(Some)
        .map_err(|error| unwired(&error.to_string()))
}

pub(super) fn verify<H: CellHost + ?Sized>(
    host: &H,
    policy: &V2Policy,
    scope: &BTreeMap<String, String>,
    source: &FactExpectation,
    row: &JsonObject,
    owner: &CountEligibility,
) -> Result<(), Refused<H::Error>> {
    let Some(proof) = host.action_write_proof(source, row).map_err(host_failure)? else {
        return Err(ActionRefusal::TargetNotFound);
    };
    if source.expected.0 == 0
        || !proof.written.contains(&source.key)
        || (source.expected.0 == 1 && text(row, &owner.issuer_field) != Some(proof.actor.as_str()))
        || binding(policy, scope, &proof.actor, proof.written.iter())?.as_deref()
            != Some(proof.rule_binding.as_str())
    {
        return Err(ActionRefusal::TargetNotFound);
    }
    Ok(())
}

pub(super) fn check_write<H: CellHost + ?Sized>(
    host: &H,
    ctx: &V2AttemptContext<'_>,
    call: &ActionCall<'_>,
    row: &Bound,
    after: &JsonObject,
) -> Result<(), Refused<H::Error>> {
    let Some(owner) = ctx.policy.count_owners.get(&row.key.object_type) else {
        return Ok(());
    };
    if text(after, &owner.active_field) != Some("active") {
        return Ok(());
    }
    if row.mode == BindingMode::Produce {
        let mut stamps = ctx
            .ext
            .action
            .writes
            .iter()
            .filter(|w| w.binding == row.name && w.property.as_str() == owner.issuer_field);
        if row.state.version.0 != 0
            || text(after, &owner.issuer_field) != Some(call.actor.as_str())
            || !stamps
                .next()
                .is_some_and(|w| ctx.clauses.stamps_actor(&w.rule))
            || stamps.next().is_some()
        {
            return Err(ActionRefusal::TargetNotFound);
        }
        return Ok(());
    }
    let before = row
        .state
        .values
        .as_ref()
        .ok_or(ActionRefusal::TargetNotFound)?;
    if owner
        .fields()
        .iter()
        .any(|&field| before.get(field) != after.get(field))
    {
        return Err(ActionRefusal::TargetNotFound);
    }
    let source = FactExpectation {
        key: row.key.clone(),
        expected: row.state.version,
    };
    verify(host, ctx.policy, &call.scope, &source, before, owner)
}
