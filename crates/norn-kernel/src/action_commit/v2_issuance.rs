use std::collections::{BTreeMap, BTreeSet};

use norn_ir::RuntimeValue;
use norn_ir::canonical::{canonical_json_of, domain_hash_hex};
use norn_ir::function::Digest;
use norn_ir::v2::claims::BindingMode;
use norn_ir::v2::decision::CountEligibility;

use crate::cell_host::{ActionWriteProof, FactVersion};

use super::super::host_failure;
use super::{
    ActionCall, ActionRefusal, Bound, CellHost, FactExpectation, FactKey, JsonObject, Refused,
    V2AttemptContext, V2Policy, mandate::text, unwired,
};

fn owner_witness<X>(
    scope: &BTreeMap<String, String>,
    actor: &str,
    owner: &CountEligibility,
    keys: &BTreeSet<&FactKey>,
) -> Result<Digest, Refused<X>> {
    domain_hash_hex(
        b"norn.count.grant-issued.v2\0",
        &(scope, actor, owner, keys),
    )
    .map(|hex| Digest::from_hex(&hex))
    .map_err(|error| unwired(&error.to_string()))
}

pub(super) fn binding<'a, X>(
    policy: &V2Policy,
    scope: &BTreeMap<String, String>,
    actor: &str,
    written: impl Iterator<Item = &'a FactKey>,
) -> Result<Option<String>, Refused<X>> {
    if policy.count_owners.is_empty() {
        return Ok(None);
    }
    let mut groups = BTreeMap::new();
    for key in written {
        if let Some(owner) = policy.count_owners.get(&key.object_type) {
            let (_, keys) = groups
                .entry(&key.object_type)
                .or_insert_with(|| (owner, BTreeSet::new()));
            keys.insert(key);
        }
    }
    if groups.is_empty() {
        return Ok(None);
    }
    let witnesses = groups
        .into_values()
        .map(|(owner, keys)| owner_witness(scope, actor, owner, &keys))
        .collect::<Result<BTreeSet<_>, _>>()?;
    let encoded = canonical_json_of(&witnesses).map_err(|error| unwired(&error.to_string()))?;
    String::from_utf8(encoded)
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
    {
        return Err(ActionRefusal::TargetNotFound);
    }
    let owner = policy
        .count_owners
        .get(&source.key.object_type)
        .ok_or(ActionRefusal::TargetNotFound)?;
    let keys = proof
        .written
        .iter()
        .filter(|key| key.object_type == source.key.object_type)
        .collect();
    let expected = owner_witness(scope, &proof.actor, owner, &keys)?;
    let encoded = RuntimeValue::from_json_text(&proof.rule_binding)
        .map_err(|_encoding| ActionRefusal::TargetNotFound)?;
    let witnesses: Vec<Digest> =
        norn_ir::runtime::decode(&encoded).map_err(|_encoding| ActionRefusal::TargetNotFound)?;
    if !witnesses.iter().all(Digest::is_well_formed)
        || !witnesses.is_sorted_by(|left, right| left < right)
        || !witnesses.contains(&expected)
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

#[cfg(test)]
fn sample_grant_owner() -> CountEligibility {
    serde_json::from_value(serde_json::json!({
        "subjectType": "desk.Shift", "beginAction": "desk.begin", "recordAction": "desk.record",
        "actorField": "counter", "subjectCompanyField": "company", "subjectBranchField": "branch",
        "principalField": "assignee", "issuerField": "issuer", "activeField": "status",
        "companyField": "company", "branchField": "branch", "grantScopeField": "scope",
        "roleField": "role", "branchRoles": ["counter"], "validFromField": "start",
        "validToField": "end"
    }))
    .expect("owner")
}

#[test]
fn joint_issuance_survives_retirement_without_extending_trust() {
    let source = |ty: &str| FactExpectation {
        key: FactKey::new(ty, "shared-id"),
        expected: FactVersion(1),
    };
    let first = source("desk.Grant");
    let retired = source("stock.Grant");
    let ordinary = source("office.Grant");
    let mut policy = V2Policy::default();
    for grant in [&first, &retired] {
        policy
            .count_owners
            .insert(grant.key.object_type.clone(), sample_grant_owner());
    }
    let scope = BTreeMap::from([("orgId".to_owned(), "org_example".to_owned())]);
    let actor = "user:issuer";
    let written = vec![first.key.clone(), ordinary.key.clone(), retired.key.clone()];
    let rule_binding = binding::<()>(&policy, &scope, actor, written.iter().rev())
        .expect("issuance")
        .expect("grant witnesses");
    let proof = ActionWriteProof {
        receipt_hash: "issued".to_owned(),
        actor: actor.to_owned(),
        written,
        rule_binding,
    };
    let check = |policy: &V2Policy, source: &FactExpectation, proof| {
        authenticate::<()>(policy, &scope, source, actor, Some(proof))
    };
    assert!(check(&policy, &first, proof.clone()).is_ok());
    assert!(check(&policy, &retired, proof.clone()).is_ok());
    policy.count_owners.remove(&retired.key.object_type);
    policy
        .count_owners
        .insert(ordinary.key.object_type.clone(), sample_grant_owner());
    assert_eq!(
        check(&policy, &first, proof.clone()).ok().as_deref(),
        Some("issued")
    );
    for denied in [&retired, &ordinary] {
        assert!(matches!(
            check(&policy, denied, proof.clone()),
            Err(ActionRefusal::TargetNotFound)
        ));
    }
    let single = binding::<()>(&policy, &scope, actor, [&first.key].into_iter())
        .expect("single authority")
        .expect("witness");
    let digest: Vec<String> = serde_json::from_str(&single).expect("digests");
    let valid = digest.first().expect("single digest");
    for rule_binding in [
        valid.clone(),
        "[]".to_owned(),
        format!(r#"["{valid}","{valid}"]"#),
        format!(r#"["{valid}","not-a-digest"]"#),
    ] {
        let invalid = ActionWriteProof {
            rule_binding,
            ..proof.clone()
        };
        assert!(matches!(
            check(&policy, &first, invalid),
            Err(ActionRefusal::TargetNotFound)
        ));
    }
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
    let owner = sample_grant_owner();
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
