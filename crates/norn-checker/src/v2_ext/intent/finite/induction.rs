mod text;

use std::collections::{BTreeMap, BTreeSet};

use norn_core::TurnFuel;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::super::{
    Assessment, CHECKED, Subject,
    program::{Analysis, FUEL_ERROR, Result},
};
use super::{condition::condition, projection, reach};
use crate::obligations::{
    GENERATOR_PROFILE, exact_commitment,
    solver::{CoreProofOutcome, GoalContext, prove_core_program_metered},
};
use crate::residual_slicer::{CertBudget, LawCertificate, LawSite};

const CERT_STEPS: u64 = 16_384;

pub(super) fn binding(subject: &Subject<'_>) -> Result<[u8; 32]> {
    let writers: Vec<_> = subject
        .writers
        .iter()
        .map(|(name, w)| (name, w.artifact, w.extension))
        .collect();
    let bytes = norn_canonical::canonical_json_exact_of(&(
        GENERATOR_PROFILE,
        subject.artifact,
        subject.payload,
        &subject.laws,
        &subject.ancestors,
        subject
            .inherited
            .iter()
            .map(|(id, law)| (id, law.binding()))
            .collect::<Vec<_>>(),
        writers,
    ))
    .map_err(|why| why.to_string())?;
    Ok(Sha256::digest(bytes).into())
}

pub(super) fn certify(
    law: &str,
    core: norn_core::AdmittedCore,
    writer_set_digest: [u8; 32],
    arithmetic_scale: u32,
    steps: u64,
    fuel: &mut TurnFuel,
) -> Result<Value> {
    let (core, observations) = text::abstract_text(core)?;
    let site = LawSite {
        law_id: law.to_owned(),
        program_digest: *core.digest(),
        writer_set_digest,
        semantics_version: 3,
        arithmetic_scale,
        expected_goals: BTreeSet::new(),
    };
    let context = GoalContext::for_site(&site, site.semantics_version, arithmetic_scale);
    let budget = CertBudget {
        steps,
        ..CertBudget::default()
    };
    let certificates = match prove_core_program_metered(&core, &context, &budget, fuel) {
        CoreProofOutcome::Proved { certificates } => certificates,
        CoreProofOutcome::Refuted { .. } => {
            return Err(format!(
                "projected writer condition for {law} does not hold on every input and prior row"
            ));
        }
        CoreProofOutcome::Unknown(reason) => return Err(format!("{law}: {reason}")),
    };
    let proof = LawCertificate::seal(site, certificates)
        .ok_or("missing or mismatched writer certificate")?;
    let digest = exact_commitment(b"norn.row-certificate/1", &[&proof.certificate_ref()])
        .map_err(|why| why.to_string())?;
    Ok(
        json!({"certificate":digest,"branches":proof.certificates().len(),"textObservations":observations}),
    )
}

pub(super) fn analyze(
    subject: &Subject<'_>,
    prepared: &super::Prepared,
    effective: Option<&super::EffectiveObjectType>,
    peer: Option<&super::dependency::Dependency<'_>>,
    fuel: &mut TurnFuel,
) -> Analysis<(Assessment, Vec<super::Row>)> {
    let super::Prepared {
        shape,
        laws,
        actions,
    } = prepared;
    let row = projection::model(shape, laws, actions)?;
    let mut weakened = BTreeMap::new();
    let direct = binding(subject)?;
    let writer_set_digest = peer.map_or(direct, |p| p.bind(direct));
    let mut evidence = BTreeMap::new();
    for (name, action) in actions {
        let projection = projection::Projection::new(&row, action, laws.values())
            .map_err(|why| format!("{name}: {why}"))?;
        let omitted = action
            .refusals
            .len()
            .saturating_sub(projection.refusals.len());
        if omitted != 0 {
            weakened.insert(name, omitted);
        }
        let mut proofs = BTreeMap::new();
        for (law, target) in laws {
            fuel.charge(CERT_STEPS).map_err(|_err| FUEL_ERROR)?;
            let condition = condition(&row, laws.values(), target, &projection)
                .map_err(|why| format!("{name}: {why}"))?;
            let proof = certify(
                law,
                condition,
                writer_set_digest,
                projection.scale,
                CERT_STEPS,
                fuel,
            )
            .map_err(|why| format!("{name}: {why}"))?;
            proofs.insert(law, proof);
        }
        evidence.insert(name, proofs);
    }
    let samples = reach::establish(
        laws,
        actions,
        effective,
        peer.map(super::dependency::Dependency::rows),
        fuel,
    )?;
    let mut report = json!({
        "method":"affine-induction",
        "checkedFields":row.keys().collect::<Vec<_>>(),
        "omittedRefusals":weakened,
        "writerCertificates":evidence,
        "witnessedWriters":actions.len()
    });
    if let Some(peer) = peer {
        report
            .as_object_mut()
            .ok_or("missing evidence record")?
            .insert("pinnedRecord".to_owned(), peer.evidence()?);
    }
    Ok((
        Assessment {
            status: CHECKED,
            evidence: report,
        },
        samples,
    ))
}

#[test]
fn writer_evidence_depends_on_parent_definitions() -> Result<()> {
    let first = json!({"objectType":{"name":"demo.Parent","properties":[]}});
    let next = json!({"objectType":{"name":"demo.Parent","properties":[{"id":"owner"}]}});
    let mut row = Subject {
        name: "demo.Child",
        artifact: "demo.Child.entity",
        payload: &Value::Null,
        ancestors: vec![&first],
        candidate: true,
        laws: BTreeMap::new(),
        inherited: BTreeMap::new(),
        writers: BTreeMap::new(),
        reads: BTreeSet::new(),
        boundaries: BTreeSet::new(),
    };
    let original = binding(&row)?;
    row.ancestors = vec![&next];
    assert_ne!(binding(&row)?, original);
    Ok(())
}
