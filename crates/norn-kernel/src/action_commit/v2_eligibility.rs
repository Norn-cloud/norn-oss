use crate::commit::{CanonicalKey, CommitModel};
use norn_core::Date;
use norn_ir::RuntimeValue;
use norn_ir::canonical::domain_hash_hex;
use norn_ir::v2::claims::ClaimRefusal;
use norn_ir::v2::decision::{CountEligibility, DecisionBasis};

use super::super::{host_failure, v2_labels::LabelRefusal};
use super::V2Stop;
use super::mandate::text;
use super::{
    ActionCall, ActionRefusal, Bound, CellHost, FactExpectation, FactKey, JsonObject, Refused,
    TypeCatalog, V2AttemptContext, V2Policy,
};

use super::effects::MAX_PREDICATE_BYTES;

pub(super) const LIVENESS: &str = "$count-eligibility";

pub(super) struct VerifiedGrant {
    source: FactExpectation,
    claim: CanonicalKey,
    rule: String,
}

impl VerifiedGrant {
    pub(super) const fn claim(&self) -> &CanonicalKey {
        &self.claim
    }

    pub(super) const fn version(&self) -> crate::cell_host::FactVersion {
        self.source.expected
    }

    pub(super) fn rule_binding(&self) -> &str {
        &self.rule
    }

    pub(super) fn pin(&self, snapshot: &mut super::Snapshot) {
        snapshot.0.insert(
            super::liveness_path(LIVENESS),
            (self.source.key.clone(), self.version()),
        );
    }

    pub(super) fn confirm<H: CellHost + ?Sized>(&self, host: &H) -> Result<(), Refused<H::Error>> {
        let row = host
            .load_reference(&self.source.key, MAX_PREDICATE_BYTES)
            .map_err(host_failure)?
            .ok_or(ActionRefusal::TargetNotFound)?;
        if row.concrete_type.as_ref() != Some(&self.source.key.object_type)
            || row.state.version != self.source.expected
            || !row.state.exists()
        {
            return Err(ActionRefusal::TargetNotFound);
        }
        Ok(())
    }
}

pub(super) fn private_key(grant: &VerifiedGrant, key: &FactKey) -> bool {
    grant.source.key == *key
        || (key.object_type.as_str() == super::ACTION_CALL_TYPE
            && super::bind::claim_key(&grant.claim) == *key)
}

pub(super) fn stopped<X>(grant: Option<&VerifiedGrant>, stop: V2Stop<X>) -> Refused<X> {
    let Some(source) = grant else {
        return super::stopped(stop);
    };
    let hidden = match &stop {
        V2Stop::StaleRead { key, .. } => private_key(source, key),
        V2Stop::Labels(reason) => matches!(reason.as_ref(),
            LabelRefusal::LineageUnavailable { path } if path.alias == LIVENESS),
        V2Stop::Claims(
            ClaimRefusal::AlreadyConsumed { claim }
            | ClaimRefusal::AlreadyProduced { claim }
            | ClaimRefusal::Missing { claim }
            | ClaimRefusal::PinnedElsewhere { claim },
        ) => source.claim.to_claim_ref() == *claim,
        V2Stop::Unwired
        | V2Stop::Replayed(_)
        | V2Stop::ReplayMismatch
        | V2Stop::DeltaDigestUnbound
        | V2Stop::Unauthorized(_)
        | V2Stop::Law { .. }
        | V2Stop::Host(_) => false,
    };
    if hidden {
        ActionRefusal::TargetNotFound
    } else {
        super::stopped(stop)
    }
}

fn unmarked<H: CellHost + ?Sized>(
    host: &H,
    policy: &V2Policy,
    catalog: &TypeCatalog<'_>,
    row: &FactExpectation,
    fields: &[&str],
) -> Result<(), Refused<H::Error>> {
    let ty = &row.key.object_type;
    let entity = catalog
        .effective_type(ty)
        .ok_or(ActionRefusal::TargetNotFound)?;
    let mut fields = fields.to_vec();
    for field in entity.keys.iter().flat_map(|key| &key.components) {
        fields.push(field.as_str());
    }
    if !entity.markings.is_empty()
        || policy.objects.get(ty).is_none_or(|marks| !marks.is_empty())
        || fields.iter().any(|&field| {
            entity
                .property(field)
                .is_none_or(|prop| !prop.markings.is_empty())
                || policy
                    .properties
                    .get(&(ty.clone(), field.to_owned()))
                    .is_none_or(|marks| !marks.is_empty())
        })
        || host
            .fact_property_markings(&row.key, row.expected, Some(&fields))
            .map_err(host_failure)?
            .is_none_or(|marks| !marks.is_empty())
    {
        return Err(ActionRefusal::TargetNotFound);
    }
    Ok(())
}

fn date_bound(row: &JsonObject, property: &str, check: impl FnOnce(Date) -> bool) -> bool {
    match row.get(property) {
        Some(RuntimeValue::Null) => true,
        Some(RuntimeValue::String(raw)) => Date::parse(raw).is_some_and(check),
        _ => false,
    }
}

fn eligible<'a>(
    spec: &CountEligibility,
    grant: &JsonObject,
    subject: &'a JsonObject,
    actor: &str,
    today: Date,
) -> Option<(&'a str, &'a str)> {
    let company = text(subject, &spec.subject_company_field)?;
    let branch = text(subject, &spec.subject_branch_field)?;
    let site = text(grant, &spec.branch_field)?;
    let scope = text(grant, &spec.grant_scope_field)?;
    let role = text(grant, &spec.role_field)?;
    (text(grant, &spec.active_field)? == "active"
        && text(grant, &spec.principal_field)? == actor
        && text(grant, &spec.issuer_field)? != actor
        && text(grant, &spec.company_field)? == company
        && (scope == "company"
            || (scope == "branch" || spec.branch_roles.iter().any(|name| name == role))
                && branch == site)
        && date_bound(grant, &spec.valid_from_field, |from| from <= today)
        && date_bound(grant, &spec.valid_to_field, |to| today <= to))
    .then_some((company, branch))
}

pub(super) fn check<H: CellHost + ?Sized>(
    host: &H,
    ctx: &V2AttemptContext<'_>,
    catalog: &TypeCatalog<'_>,
    call: &ActionCall<'_>,
    bound: &[Bound],
) -> Result<Option<VerifiedGrant>, Refused<H::Error>> {
    let decl = &ctx.ext.action;
    let Some(binding) = &decl.count_binding else {
        return Ok(None);
    };
    let Some(ty) = &binding.eligibility else {
        return Ok(None);
    };
    let denied = || ActionRefusal::TargetNotFound;
    let basis = decl.decision_basis.ok_or_else(denied)?;
    let owner = ctx.policy.count_owners.get(ty).ok_or_else(denied)?;
    if decl.contract.action_id != call.action.action_id
        || catalog.storage_family(ty).len() != 1
        || bound.iter().any(|row| row.name == LIVENESS)
        || !owner.permits(&decl.contract, basis, binding)
        || norn_checker::v2_ext::validate_count_contract(binding, basis, &decl.contract).is_err()
        || !ctx.clauses.count_effects_are_bounded(basis, decl)
    {
        return Err(denied());
    }
    let subject = bound.first().ok_or_else(denied)?;
    let mut fields = vec![
        owner.subject_company_field.as_str(),
        &owner.subject_branch_field,
    ];
    if basis == DecisionBasis::RecordCount {
        fields.push(&owner.actor_field);
    }
    unmarked(
        host,
        ctx.policy,
        catalog,
        &FactExpectation {
            key: subject.key.clone(),
            expected: subject.state.version,
        },
        &fields,
    )?;
    let id = ctx.ids.get(&binding.authority).ok_or_else(denied)?;
    let key = FactKey::new(ty.as_str(), id.as_str());
    if crate::check_fact_key_identity::<H::Error>(&key).is_err() {
        return Err(denied());
    }
    let required = owner.fields();
    if !host.supports_projected_read(ty, &required) || !host.supports_reference_reads() {
        return Err(denied());
    }
    let row = host
        .load_projected(&key, &required, MAX_PREDICATE_BYTES)
        .map_err(host_failure)?
        .filter(|fact| fact.concrete_type.as_ref() == Some(ty))
        .ok_or_else(denied)?;
    let grant = row.state.values.as_ref().ok_or_else(denied)?;
    let source = FactExpectation {
        key,
        expected: row.state.version,
    };
    unmarked(host, ctx.policy, catalog, &source, &required)?;
    let scope = eligible(
        owner,
        grant,
        subject.state.values.as_ref().ok_or_else(denied)?,
        &call.actor,
        ctx.today,
    )
    .ok_or_else(denied)?;
    let issuance = super::issuance::verify(host, ctx.policy, &call.scope, &source, grant, owner)?;
    let rule = domain_hash_hex(
        b"norn.count.eligibility.v1\0",
        &(
            &call.scope,
            &call.actor,
            &decl.access,
            basis,
            binding,
            owner,
            &subject.key,
            scope,
            &source.key,
            issuance,
        ),
    )
    .map_err(|_error| denied())?;
    let claim = CommitModel::new(catalog)
        .try_canonical_key(&source.key)
        .ok_or_else(denied)?;
    Ok(Some(VerifiedGrant {
        source,
        claim,
        rule,
    }))
}

#[cfg(test)]
mod tests {
    use super::super::{bind::claim_key, liveness_path};
    use super::{
        ActionRefusal, CanonicalKey, ClaimRefusal, FactExpectation, FactKey, LIVENESS,
        LabelRefusal, V2Stop, VerifiedGrant, stopped,
    };
    use crate::cell_host::FactVersion;

    #[test]
    fn hide_grant_conflicts_but_preserve_visible_stale_reads() {
        let source = FactExpectation {
            key: FactKey::new("desk.Grant", "grant"),
            expected: FactVersion(1),
        };
        let other = FactKey::new("desk.Shift", "shift");
        let parents = [(source.key.object_type.clone(), None)].into();
        let canonical =
            CanonicalKey::try_from_parent_map(&source.key, &parents).expect("grant type");
        let claim = canonical.to_claim_ref();
        let grant = VerifiedGrant {
            source,
            claim: canonical,
            rule: String::new(),
        };
        let stale = |key| V2Stop::<()>::StaleRead {
            key,
            read: FactVersion(1),
            now: FactVersion(2),
        };
        for stop in [
            stale(grant.source.key.clone()),
            stale(claim_key(&grant.claim)),
            V2Stop::Claims(ClaimRefusal::PinnedElsewhere { claim }),
            V2Stop::Labels(Box::new(LabelRefusal::LineageUnavailable {
                path: liveness_path(LIVENESS),
            })),
        ] {
            assert!(matches!(
                stopped(Some(&grant), stop),
                ActionRefusal::TargetNotFound
            ));
        }
        assert!(matches!(stopped(Some(&grant), stale(other.clone())),
            ActionRefusal::StalePreconditionRead {key,link:None} if key == other));
        assert!(matches!(
            stopped(None, stale(grant.source.key)),
            ActionRefusal::StalePreconditionRead { .. }
        ));
    }
}
