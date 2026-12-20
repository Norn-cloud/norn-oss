use std::collections::{BTreeMap, BTreeSet};

use norn_core::TurnFuel;
use norn_ir::v2::ty::CoreType;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::super::{
    Assessment, CHECKED, Subject,
    program::{Analysis, FUEL_ERROR, Program, Result, Shape},
};
use super::{Action, condition::condition, reach};
use crate::obligations::{
    GENERATOR_PROFILE, exact_commitment,
    solver::{CoreProofOutcome, GoalContext, prove_core_program_metered},
};
use crate::residual_slicer::{CertBudget, LawCertificate, LawSite};

const MAX_FIELDS: usize = 16;
const CERT_STEPS: u64 = 16_384;

fn binding(subject: &Subject<'_>) -> Result<[u8; 32]> {
    let writers: Vec<_> = subject
        .writers
        .iter()
        .map(|(name, w)| (name, w.artifact, w.extension))
        .collect();
    let bytes = norn_canonical::canonical_json_exact_of(&(
        GENERATOR_PROFILE,
        subject.artifact,
        subject.payload,
        writers,
    ))
    .map_err(|why| why.to_string())?;
    Ok(Sha256::digest(bytes).into())
}

fn scale(shape: &Shape) -> Result<Option<u8>> {
    if shape.len() > MAX_FIELDS {
        return Err(format!(
            "more than {MAX_FIELDS} fields in a writer condition"
        ));
    }
    let mut scale = None;
    for ty in shape.values() {
        let next = if ty == &CoreType::Bool {
            continue;
        } else if matches!(ty, CoreType::Int(_)) {
            0
        } else if let Some((dec, _)) = ty.decimal_parts()
            && dec.rounding.is_none()
            && dec.scale <= 18
        {
            dec.scale
        } else {
            return Err("wide row proofs require booleans or exact numeric fields".into());
        };
        if scale.replace(next).is_some_and(|s| s != next) {
            return Err("mixed scales in one row condition".into());
        }
    }
    Ok(scale)
}

fn certify(
    law: &str,
    core: &norn_core::AdmittedCore,
    writer_set_digest: [u8; 32],
    arithmetic_scale: u32,
    fuel: &mut TurnFuel,
) -> Result<Value> {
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
        steps: CERT_STEPS,
        ..CertBudget::default()
    };
    let certificates = match prove_core_program_metered(core, &context, &budget, fuel) {
        CoreProofOutcome::Proved { certificates } => certificates,
        CoreProofOutcome::Refuted { .. } => {
            return Err(format!(
                "writer does not establish {law} for every permitted input and prior row"
            ));
        }
        CoreProofOutcome::Unknown(reason) => return Err(format!("{law}: {reason}")),
    };
    let proof = LawCertificate::seal(site, certificates)
        .ok_or("missing or mismatched writer certificate")?;
    let digest = exact_commitment(b"norn.row-certificate/1", &[&proof.certificate_ref()])
        .map_err(|why| why.to_string())?;
    Ok(json!({"certificate":digest,"branches":proof.certificates().len()}))
}

pub(super) fn analyze(
    subject: &Subject<'_>,
    shape: &Shape,
    laws: &BTreeMap<String, Program>,
    actions: &BTreeMap<String, Action>,
    fuel: &mut TurnFuel,
) -> Analysis<Assessment> {
    let row_scale = scale(shape)?;
    let writer_set_digest = binding(subject)?;
    let mut evidence = BTreeMap::new();
    for (name, action) in actions {
        let input_scale = scale(&action.inputs)?;
        let arithmetic_scale = u32::from(row_scale.or(input_scale).unwrap_or(0));
        if row_scale.zip(input_scale).is_some_and(|(x, y)| x != y) {
            return Err(format!("{name}: mixed scales between row and inputs").into());
        }
        let mut proofs = BTreeMap::new();
        for (law, target) in laws {
            fuel.charge(CERT_STEPS).map_err(|_err| FUEL_ERROR)?;
            let condition =
                condition(shape, laws, target, action).map_err(|why| format!("{name}: {why}"))?;
            let proof = certify(law, &condition, writer_set_digest, arithmetic_scale, fuel)
                .map_err(|why| format!("{name}: {why}"))?;
            proofs.insert(law, proof);
        }
        evidence.insert(name, proofs);
    }
    let witnessed = reach::establish(laws, actions, fuel)?;
    Ok(Assessment {
        status: CHECKED,
        evidence: json!({"method":"affine-induction","writerCertificates":evidence,"witnessedWriters":witnessed}),
    })
}
