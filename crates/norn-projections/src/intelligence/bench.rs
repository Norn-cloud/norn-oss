//! Reproducible benchmark over the same governed records accepted by the compilers.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::optimization::SolveStatus;

use super::{
    IntelligenceError, Receipt, Snapshot, anomaly, blast_radius, causal, compliance, identifier,
    invalid, ocel, optimize_compiler, receipt, unique, variance,
};

mod synthetic;
pub use synthetic::{prove_synthetic, synthetic_domains};

/// Inputs from one domain snapshot. The same runner handles every domain.
#[derive(Debug, Clone)]
pub struct Domain {
    pub name: String,
    pub snapshot: Snapshot,
    pub allocation: optimize_compiler::Allocation,
    pub transitions: Vec<ocel::Transition>,
    pub process_window_ms: (i64, i64),
    pub nodes: Vec<blast_radius::Node>,
    pub links: Vec<blast_radius::Link>,
    pub origin: blast_radius::Origin,
    pub max_hops: usize,
    pub anomaly_policy: anomaly::AnomalyPolicy,
    pub valued_events: Vec<anomaly::ValuedEvent>,
    pub slices: Vec<variance::Slice>,
    pub compliance_policy: compliance::Policy,
    pub compliance_events: Vec<compliance::Event>,
    pub deadlines: Vec<compliance::Deadline>,
    pub compliance_cutoff_ms: i64,
    pub experiment: causal::Experiment,
    pub observations: Vec<causal::Observation>,
}

/// Seven compiler receipts preserve inspectable evidence and original provenance.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Compilers {
    pub optimization: optimize_compiler::CompiledOptimizationReceipt,
    pub process: Receipt<ocel::ProcessMining>,
    pub blast_radius: Receipt<blast_radius::BlastRadius>,
    pub anomaly: Receipt<anomaly::Anomalies>,
    pub variance: Receipt<variance::Variance>,
    pub compliance: Receipt<compliance::Audit>,
    pub causal: Receipt<causal::DifferenceInDifferences>,
}

/// Run the same pure compiler pipeline over one domain. Reject infeasible or
/// uncertified allocations and any observed compliance violation.
pub fn run(domain: &Domain) -> Result<Receipt<Compilers>, IntelligenceError> {
    identifier(&domain.name)?;
    let snapshot = &domain.snapshot;
    let optimization = optimize_compiler::project(snapshot, &domain.allocation)?;
    if optimization
        .evidence
        .optimization
        .as_ref()
        .is_none_or(|value| value.status != SolveStatus::Optimal)
    {
        return Err(invalid(format!(
            "{} has no certified allocation",
            domain.name
        )));
    }
    let compliance = compliance::project(
        snapshot,
        &domain.compliance_policy,
        &domain.compliance_events,
        &domain.deadlines,
        domain.compliance_cutoff_ms,
    )?;
    if !compliance.evidence.findings.is_empty() {
        return Err(invalid(format!(
            "{} has compliance Law violations",
            domain.name
        )));
    }

    let (start_ms, end_ms) = domain.process_window_ms;
    let evidence = Compilers {
        optimization,
        process: ocel::project(snapshot, &domain.transitions, start_ms, end_ms)?,
        blast_radius: blast_radius::project(
            snapshot,
            &domain.nodes,
            &domain.links,
            &domain.origin,
            domain.max_hops,
        )?,
        anomaly: anomaly::project(snapshot, &domain.anomaly_policy, &domain.valued_events)?,
        variance: variance::project(snapshot, &domain.slices)?,
        compliance,
        causal: causal::project(snapshot, &domain.experiment, &domain.observations)?,
    };
    let compiler_inputs = [
        &evidence.optimization.input_sha256,
        &evidence.process.input_sha256,
        &evidence.blast_radius.input_sha256,
        &evidence.anomaly.input_sha256,
        &evidence.variance.input_sha256,
        &evidence.compliance.input_sha256,
        &evidence.causal.input_sha256,
    ];
    let input = (&domain.name, compiler_inputs.map(String::clone));
    receipt(
        b"norn.intelligence.benchmark.v1\0",
        snapshot,
        &input,
        evidence,
    )
}

/// Run every domain twice and compare canonical evidence bytes. Timings can
/// be measured by the caller without making evidence depend on a clock.
pub fn prove_repeatable(
    domains: &[Domain],
) -> Result<BTreeMap<String, Receipt<Compilers>>, IntelligenceError> {
    unique(domains.iter().map(|domain| domain.name.as_str()))?;
    if domains.is_empty() {
        return Err(invalid("empty benchmark suite"));
    }
    domains
        .iter()
        .map(|domain| {
            let first = run(domain)?;
            let second = run(domain)?;
            if first.to_canonical_json_bytes()? != second.to_canonical_json_bytes()? {
                return Err(invalid(format!(
                    "{} produced non-repeatable evidence",
                    domain.name
                )));
            }
            Ok((domain.name.clone(), first))
        })
        .collect()
}
