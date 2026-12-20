use std::collections::{BTreeMap, BTreeSet};

use norn_ir::canonical::domain_hash_hex;
use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::decision::CountEligibility;

use crate::cell_host::{ActionWriteProof, FactVersion};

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

fn authenticate<X>(
    policy: &V2Policy,
    scope: &BTreeMap<String, String>,
    source: &FactExpectation,
    issuer: &str,
    proof: Option<ActionWriteProof>,
) -> Result<String, Refused<X>> {
    let proof = proof.ok_or(ActionRefusal::TargetNotFound)?;
    if source.expected.0 == 0
        || proof.receipt_hash.is_empty()
        || !proof.written.contains(&source.key)
        || (source.expected.0 == 1 && issuer != proof.actor)
        || binding(policy, scope, &proof.actor, proof.written.iter())?.as_deref()
            != Some(proof.rule_binding.as_str())
    {
        return Err(ActionRefusal::TargetNotFound);
    }
    Ok(proof.receipt_hash)
}

pub(super) fn verify<H: CellHost + ?Sized>(
    host: &H,
    policy: &V2Policy,
    scope: &BTreeMap<String, String>,
    source: &FactExpectation,
    row: &JsonObject,
    owner: &CountEligibility,
) -> Result<String, Refused<H::Error>> {
    let issuer = text(row, &owner.issuer_field).ok_or(ActionRefusal::TargetNotFound)?;
    let issued_fields = owner
        .fields()
        .into_iter()
        .map(|name| {
            row.get(name)
                .map(|value| (name.to_owned(), value.clone()))
                .ok_or(ActionRefusal::TargetNotFound)
        })
        .collect::<Result<JsonObject, Refused<H::Error>>>()?;
    let check = |version| {
        let proof = host
            .action_write_proof(version, &issued_fields)
            .map_err(host_failure)?;
        authenticate(policy, scope, version, issuer, proof)
    };
    let latest = check(source)?;
    if source.expected.0 == 1 {
        return Ok(latest);
    }
    check(&FactExpectation {
        key: source.key.clone(),
        expected: FactVersion(1),
    })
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
    if text(after, &owner.active_field).ok_or(ActionRefusal::TargetNotFound)? != "active" {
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
    verify(host, ctx.policy, &call.scope, &source, before, owner).map(|_| ())
}

#[test]
fn validate_each_issued_authority_against_its_action_witness() {
    let source = FactExpectation {
        key: FactKey::new("desk.Grant", "first"),
        expected: FactVersion(1),
    };
    let second = FactKey::new("desk.Grant", "second");
    let other = FactKey::new("desk.Person", "third");
    let scope = BTreeMap::from([("orgId".to_owned(), "org_example".to_owned())]);
    let owner = serde_json::from_value(serde_json::json!({
        "subjectType": "desk.Shift", "beginAction": "desk.begin", "recordAction": "desk.record",
        "actorField": "counter", "subjectCompanyField": "company", "subjectBranchField": "branch",
        "principalField": "assignee", "issuerField": "issuer", "activeField": "status",
        "companyField": "company", "branchField": "branch", "grantScopeField": "scope",
        "roleField": "role", "branchRoles": ["counter"], "validFromField": "start",
        "validToField": "end"
    }))
    .expect("owner");
    let mut policy = V2Policy::default();
    policy
        .count_owners
        .insert(source.key.object_type.clone(), owner);
    let grants = [&second, &source.key];
    let actor = "user:issuer";
    let proof = ActionWriteProof {
        receipt_hash: "original receipt".to_owned(),
        actor: actor.to_owned(),
        rule_binding: binding::<()>(&policy, &scope, actor, grants.into_iter())
            .expect("binding")
            .expect("signed grants"),
        written: vec![source.key.clone(), other, second.clone()],
    };
    let accepted = authenticate::<()>(&policy, &scope, &source, actor, Some(proof.clone()));
    assert_eq!(accepted.ok(), Some(proof.receipt_hash.clone()));
    let missing = ActionWriteProof {
        written: vec![second],
        ..proof.clone()
    };
    let unrelated = ActionWriteProof {
        written: vec![source.key.clone()],
        ..proof.clone()
    };
    let foreign = BTreeMap::from([("orgId".to_owned(), "org_other".to_owned())]);
    let rewritten = ActionWriteProof {
        actor: "user:other".to_owned(),
        ..proof.clone()
    };
    let updated = FactExpectation {
        key: source.key.clone(),
        expected: FactVersion(2),
    };
    for result in [
        authenticate::<()>(&policy, &scope, &source, actor, None),
        authenticate(&policy, &scope, &source, actor, Some(missing)),
        authenticate(&policy, &scope, &source, actor, Some(unrelated)),
        authenticate(&policy, &scope, &source, "user:other", Some(proof.clone())),
        authenticate(&policy, &scope, &updated, actor, Some(rewritten)),
        authenticate(&policy, &foreign, &source, actor, Some(proof.clone())),
    ] {
        assert!(matches!(result, Err(ActionRefusal::TargetNotFound)));
    }
    policy
        .count_owners
        .get_mut(&source.key.object_type)
        .expect("grant")
        .branch_roles
        .clear();
    assert!(matches!(
        authenticate::<()>(&policy, &scope, &source, actor, Some(proof)),
        Err(ActionRefusal::TargetNotFound)
    ));
}
