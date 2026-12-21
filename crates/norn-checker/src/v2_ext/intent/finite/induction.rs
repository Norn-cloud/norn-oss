mod text;

use std::collections::{BTreeMap, BTreeSet};

use norn_core::TurnFuel;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::super::{
    Assessment, CHECKED, Subject,
    program::{Analysis, FUEL_ERROR, Result},
};
use super::{
    condition::{condition, storage_condition},
    projection, reach,
};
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

#[derive(Default)]
struct WriterEvidence<'a> {
    laws: BTreeMap<&'a str, Value>,
    storage: Vec<Value>,
    retained: BTreeSet<usize>,
    partial: BTreeSet<usize>,
}

fn prove_writer<'a>(
    name: &str,
    action: &super::Action,
    parts: &[projection::Component<'a>],
    writers: [u8; 32],
    fuel: &mut TurnFuel,
) -> Result<WriterEvidence<'a>> {
    let identity: [u8; 32] = Sha256::new()
        .chain_update(b"norn.typed-writer/1")
        .chain_update(writers)
        .chain_update(name.as_bytes())
        .finalize()
        .into();
    let mut remaining = super::MAX_RULES;
    let alternatives = action
        .refusals
        .iter()
        .map(|guard| guard.split_refusal(&mut remaining, fuel))
        .collect::<Result<Vec<_>>>()?;
    let mut evidence = WriterEvidence::default();
    for part in parts {
        let fields = &part.fields;
        let checks = part.range_checks(action)?;
        if part.laws.is_empty() && checks.is_empty() {
            continue;
        }
        let laws = part.laws.values().copied();
        let choices: Vec<_> = alternatives
            .iter()
            .zip(&action.refusals)
            .map(|(split, guard)| split.for_component(guard, fields))
            .collect();
        let guards = choices
            .iter()
            .enumerate()
            .flat_map(|(index, (terms, _))| terms.iter().map(move |term| (index, term)));
        let projection = projection::Projection::new(fields, action, laws.clone(), guards, false)?;
        for (index, &(_, total)) in choices.iter().enumerate() {
            let used = projection
                .refusals
                .iter()
                .filter(|(i, _)| *i == index)
                .count();
            if used > 0 {
                evidence.retained.insert(index);
                if used < total {
                    evidence.partial.insert(index);
                }
            }
        }
        if part.laws.is_empty() {
            fuel.charge(u64::from(super::condition::MAX_BINDINGS))
                .map_err(|_err| FUEL_ERROR)?;
            let bytes =
                norn_canonical::canonical_json_exact_of(&checks).map_err(|e| e.to_string())?;
            let scope = Sha256::new()
                .chain_update(b"norn.typed-storage/1")
                .chain_update(identity)
                .chain_update(bytes)
                .finalize()
                .into();
            let core = storage_condition(fields, &projection)?;
            let mut proof = certify("storage", core, scope, projection.scale, CERT_STEPS, fuel)?;
            proof
                .as_object_mut()
                .ok_or("missing storage evidence")?
                .insert("checkedFields".to_owned(), json!(checks));
            evidence.storage.push(proof);
        }
        for (&law, &target) in &part.laws {
            fuel.charge(u64::from(super::condition::MAX_BINDINGS))
                .map_err(|_err| FUEL_ERROR)?;
            let core = condition(fields, laws.clone(), target, &projection)?;
            let proof = certify(law, core, identity, projection.scale, CERT_STEPS, fuel)?;
            evidence.laws.insert(law, proof);
        }
    }
    Ok(evidence)
}

pub(super) struct Proven {
    pub(super) assessment: Assessment,
    pub(super) samples: Vec<Vec<super::Row>>,
    pub(super) binding: [u8; 32],
}

struct Certificates {
    evidence: Value,
    writers: usize,
}

impl Certificates {
    fn witnessed(mut self, association: Option<(&str, Value)>) -> Result<Assessment> {
        let fields = self
            .evidence
            .as_object_mut()
            .ok_or("missing evidence record")?;
        fields.insert("witnessedWriters".to_owned(), json!(self.writers));
        if let Some((kind, value)) = association {
            fields.insert(kind.to_owned(), value);
        }
        Ok(Assessment {
            status: CHECKED,
            evidence: self.evidence,
        })
    }
}

pub(super) fn linked_fields<'a>(
    laws: impl Iterator<Item = &'a super::Program>,
) -> Result<Option<Value>> {
    let mut plain = BTreeSet::new();
    let mut indexed = BTreeMap::<_, BTreeSet<_>>::new();
    for (link, field) in laws.flat_map(super::Program::reference_fields) {
        if let Some(link) = link {
            indexed.entry(link).or_default().insert(field);
        } else {
            plain.insert(field);
        }
    }
    if !plain.is_empty() || !indexed.is_empty() {
        if !plain.is_empty() && !indexed.is_empty() {
            return Err("inconsistent linked record slots".into());
        }
        let fields = if plain.is_empty() {
            json!(indexed)
        } else {
            json!(plain)
        };
        return Ok(Some(fields));
    }
    Ok(None)
}

fn certificates(
    prepared: &super::Prepared,
    writer_set_digest: [u8; 32],
    fuel: &mut TurnFuel,
) -> Result<Certificates> {
    let super::Prepared {
        shape,
        columns,
        laws,
        actions,
    } = prepared;
    let row = projection::model(shape, laws, actions)?;
    let mut omitted_guards = BTreeMap::new();
    let mut weakened = BTreeMap::new();
    let mut evidence = BTreeMap::new();
    let parts = projection::components(&row, laws, actions)?;
    let mut storage = BTreeMap::new();
    for (name, action) in actions {
        let proof = prove_writer(name, action, &parts, writer_set_digest, fuel)
            .map_err(|why| format!("{name}: {why}"))?;
        if proof
            .laws
            .keys()
            .copied()
            .ne(laws.keys().map(String::as_str))
        {
            return Err(format!("{name}: incomplete law coverage"));
        }
        let omitted = action.refusals.len().saturating_sub(proof.retained.len());
        if omitted != 0 {
            omitted_guards.insert(name, omitted);
        }
        if !proof.partial.is_empty() {
            weakened.insert(name, proof.partial.len());
        }
        if !proof.storage.is_empty() {
            storage.insert(name, proof.storage);
        }
        evidence.insert(name, proof.laws);
    }
    let mut report = json!({
        "method":"affine-induction",
        "checkedFields":row.keys().collect::<Vec<_>>(),
        "omittedRefusals":omitted_guards,
        "writerCertificates":evidence
    });
    if let Some(fields) = linked_fields(laws.values())? {
        report
            .as_object_mut()
            .ok_or("missing evidence record")?
            .insert("linkedFields".to_owned(), fields);
    }
    if columns.active() {
        report
            .as_object_mut()
            .ok_or("missing evidence record")?
            .insert(columns.count_key().to_owned(), json!(columns.field_count()));
    }
    if !weakened.is_empty() {
        report
            .as_object_mut()
            .ok_or("missing evidence record")?
            .insert("weakenedRefusals".to_owned(), json!(weakened));
    }
    if !storage.is_empty() {
        report
            .as_object_mut()
            .ok_or("missing evidence record")?
            .insert("storageCertificates".to_owned(), json!(storage));
    }
    Ok(Certificates {
        evidence: report,
        writers: actions.len(),
    })
}

pub(super) fn coupled(
    [source, target]: [&super::Prepared; 2],
    types: [Option<&super::EffectiveObjectType>; 2],
    binding: [u8; 32],
    record: &Value,
    fuel: &mut TurnFuel,
) -> Analysis<([Assessment; 2], Vec<super::Row>)> {
    let for_side = |side: &[u8]| {
        Sha256::new()
            .chain_update(b"norn.typed-coupled-side/1")
            .chain_update(binding)
            .chain_update(side)
            .finalize()
            .into()
    };
    let source_proofs = certificates(source, for_side(b"source"), fuel)?;
    let target_proofs = certificates(target, for_side(b"target"), fuel)?;
    let samples = reach::coupled::establish(source, target, types, fuel)?;
    let source = source_proofs.witnessed(Some(("coupledRecord", record.clone())))?;
    let target = target_proofs.witnessed(Some(("coupledRecord", record.clone())))?;
    Ok(([source, target], samples))
}

pub(super) fn analyze(
    subject: &Subject<'_>,
    prepared: &super::Prepared,
    effective: Option<&super::EffectiveObjectType>,
    peer: Option<&super::dependency::Dependency<'_>>,
    retain: bool,
    fuel: &mut TurnFuel,
) -> Analysis<Proven> {
    let direct = binding(subject)?;
    let binding = peer.map_or(direct, |p| p.bind(direct));
    let proof = certificates(prepared, binding, fuel)?;
    let samples = reach::establish(
        prepared,
        effective,
        peer.map(super::dependency::Dependency::rows),
        retain,
        fuel,
    )?;
    let link = peer
        .map(super::dependency::Dependency::evidence)
        .transpose()?;
    Ok(Proven {
        assessment: proof.witnessed(link.map(|value| ("pinnedRecord", value)))?,
        samples,
        binding,
    })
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
