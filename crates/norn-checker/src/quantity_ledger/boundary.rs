//! Compact conservation seal and template evaluation boundary.

use std::collections::{BTreeMap, BTreeSet};

use norn_ir::Diagnostic;
#[allow(
    clippy::wildcard_imports,
    reason = "quantity-ledger IR vocabulary is scoped to this boundary"
)]
use norn_ir::quantity_ledger::*;
use sha2::{Digest, Sha256};

use super::diagnostic_codes as c;
use super::{
    CompiledLedgerLeg, CompiledLedgerPack, CompiledLedgerTemplate, LedgerDiagnostics,
    check_ledger_pack_raw, diag, fail, has_str,
};

/// Evaluates one compiled template with checked `i128` arithmetic.
#[allow(
    clippy::too_many_lines,
    reason = "input validation and exact leg evaluation run in one bounded pass"
)]
pub fn evaluate_ledger_template(
    pack: &CompiledLedgerPack,
    template_id: &str,
    inputs: &[LedgerParameterValue],
) -> Result<LedgerTemplateEvaluation, Vec<Diagnostic>> {
    let Some(tpl) = pack.templates.get(template_id) else {
        return Err(vec![diag(
            c::UNKNOWN_TEMPLATE,
            format!("unknown compiled template `{template_id}`"),
            "templateId",
            Some(pack.pack_id.clone()),
        )]);
    };
    let mut d = LedgerDiagnostics::new(Some(pack.pack_id.clone()));
    let (mut seen, mut values) = (BTreeSet::new(), BTreeMap::new());
    for (idx, inp) in inputs.iter().enumerate() {
        let path = format!("parameters[{idx}]");
        if !seen.insert(inp.parameter_id.as_str()) {
            fail!(
                d,
                DUPLICATE_INPUT,
                format!("{path}.parameterId"),
                "duplicate parameter `{}`",
                inp.parameter_id
            );
            continue;
        }
        let Some(p) = tpl.parameters.get(&inp.parameter_id) else {
            fail!(
                d,
                UNKNOWN_INPUT,
                format!("{path}.parameterId"),
                "unknown parameter `{}`",
                inp.parameter_id
            );
            continue;
        };
        if inp.scale != p.scale {
            fail!(
                d,
                INPUT_SCALE_MISMATCH,
                format!("{path}.scale"),
                "parameter `{}` scale mismatch",
                inp.parameter_id
            );
            continue;
        }
        let Some(val) = d.parse_i128(&inp.unscaled, format!("{path}.unscaled")) else {
            continue;
        };
        if val < p.min_unscaled || val > p.max_unscaled {
            fail!(
                d,
                INPUT_OUT_OF_BOUNDS,
                format!("{path}.unscaled"),
                "parameter `{}` out of bounds",
                inp.parameter_id
            );
            continue;
        }
        values.insert(inp.parameter_id.clone(), val);
    }
    for pid in tpl.parameters.keys() {
        if !has_str(&seen, pid) {
            fail!(
                d,
                MISSING_INPUT,
                "parameters",
                "missing runtime parameter `{pid}`"
            );
        }
    }
    if !d.entries.is_empty() {
        return Err(d.entries);
    }

    let mut legs = Vec::with_capacity(tpl.legs.len());
    let mut residuals: BTreeMap<(&str, &str), i128> = BTreeMap::new();
    for (idx, leg) in tpl.legs.iter().enumerate() {
        let lp = format!("legs[{idx}].amount");
        let mut amount = leg.amount.constant;
        for (pid, coeff) in &leg.amount.coefficients {
            let Some(&inp) = values.get(pid) else {
                fail!(d, MISSING_INPUT, &lp, "missing parameter `{pid}`");
                continue;
            };
            let Some(next) = coeff.checked_mul(inp).and_then(|t| amount.checked_add(t)) else {
                fail!(
                    d,
                    EVALUATION_OVERFLOW,
                    &lp,
                    "leg `{}` amount overflowed i128",
                    leg.leg_id
                );
                continue;
            };
            amount = next;
        }
        let key = (leg.unit_id.as_str(), leg.layer.as_str());
        let prev = residuals.get(&key).copied().unwrap_or(0);
        if let Some(sum) = prev.checked_add(amount) {
            residuals.insert(key, sum);
        } else {
            d.err(
                c::EVALUATION_OVERFLOW,
                "runtime balance assertion overflowed i128",
                &lp,
            );
        }
        legs.push(EvaluatedLedgerLeg {
            leg_id: leg.leg_id.clone(),
            account_id: leg.account_id.clone(),
            unit_id: leg.unit_id.clone(),
            layer: leg.layer.clone(),
            unit_precision: leg.unit_precision,
            amount_unscaled: amount.to_string(),
        });
    }
    for ((uid, layer), res) in residuals {
        if res != 0 {
            fail!(
                d,
                RUNTIME_UNBALANCED,
                "legs",
                "runtime residual {res} for `{uid}`/`{layer}`"
            );
        }
    }
    if !d.entries.is_empty() {
        return Err(d.entries);
    }
    Ok(LedgerTemplateEvaluation {
        pack_id: pack.pack_id.clone(),
        template_id: tpl.template_id.clone(),
        legs,
    })
}

/// Validates identifiers, exact numeric premises, and conservation.
#[must_use]
pub fn validate_ledger_pack(pack: &LedgerPackIr) -> LedgerPackValidation {
    check_ledger_pack_raw(pack).0
}

/// Compiles a valid pack into the normalized representation consumed at runtime.
pub fn compile_ledger_pack(
    pack: &LedgerPackIr,
) -> Result<CompiledLedgerPack, LedgerPackValidation> {
    let (v, compiled, _, _) = check_ledger_pack_raw(pack);
    v.ok.then_some(compiled).ok_or(v)
}

impl CompiledLedgerPack {
    /// Certifies symbolic conservation via the CONS-LINEAR-1 decision core.
    pub fn certify_conservation(
        &self,
    ) -> Result<
        crate::obligations::conservation::LedgerPackCertification,
        crate::obligations::conservation::Failure,
    > {
        crate::obligations::conservation::certify_ledger_pack(self)
    }
}

impl CompiledLedgerTemplate {
    pub fn parameter_ids(&self) -> impl Iterator<Item = &str> {
        self.parameters.keys().map(String::as_str)
    }
    #[must_use]
    pub fn parameter_count(&self) -> usize {
        self.parameters.len()
    }
    #[must_use]
    pub fn parameter_scale(&self, parameter_id: &str) -> Option<u8> {
        self.parameters.get(parameter_id).map(|p| p.scale)
    }
}

impl CompiledLedgerLeg {
    #[must_use]
    pub const fn constant_unscaled(&self) -> i128 {
        self.amount.constant
    }
    #[must_use]
    pub const fn coefficients_unscaled(&self) -> &BTreeMap<String, i128> {
        &self.amount.coefficients
    }
}

pub(crate) fn normalize_ledger_pack_for_conservation(
    pack: &LedgerPackIr,
) -> Result<CompiledLedgerPack, LedgerPackValidation> {
    let (v, compiled, _, trunc) = check_ledger_pack_raw(pack);
    let only_bal = !trunc
        && v.diagnostics
            .iter()
            .all(|d| d.code == c::UNBALANCED_CONSTANT || d.code == c::UNBALANCED_COEFFICIENT);
    if only_bal { Ok(compiled) } else { Err(v) }
}

/// Checked pack plus the exact conservation certificates the runtime may rely on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerPackSeal {
    pack_sha256: String,
    ontology_artifact: LedgerOntologyArtifactPin,
    unit_bindings_sha256: String,
    certificates: Vec<ConservationCertificate>,
    compiled: CompiledLedgerPack,
}

impl LedgerPackSeal {
    #[must_use]
    pub fn pack_sha256(&self) -> &str {
        self.pack_sha256.as_str()
    }
    #[must_use]
    pub fn certificates(&self) -> &[ConservationCertificate] {
        self.certificates.as_slice()
    }
    #[must_use]
    pub fn pack_id(&self) -> &str {
        self.compiled.pack_id.as_str()
    }
    #[must_use]
    pub fn ontology_artifact(&self) -> &LedgerOntologyArtifactPin {
        &self.ontology_artifact
    }
    #[must_use]
    pub fn unit_bindings_sha256(&self) -> &str {
        self.unit_bindings_sha256.as_str()
    }
    #[must_use]
    pub const fn compiled(&self) -> &CompiledLedgerPack {
        &self.compiled
    }
}

/// Domain-separated SHA-256 identity of the exact ordered pack IR.
#[must_use]
pub fn ledger_pack_sha256(pack: &LedgerPackIr) -> String {
    let mut hash = StableHash::new(b"norn.quantity.ledger-pack.v3");
    match norn_canonical::canonical_json_exact_of(pack) {
        Ok(bytes) => hash.part(b"pack", &bytes),
        Err(_) => hash.part(b"unencodable", b"pack"),
    }
    hash.finish()
}

/// Domain-separated identity of the ontology pin and ordered pack-local unit bindings.
#[must_use]
pub fn ledger_unit_bindings_sha256(pack: &LedgerPackIr) -> String {
    let mut hash = StableHash::new(b"norn.quantity.unit-bindings.v1");
    hash.ontology_pin(&pack.ontology_artifact);
    for u in &pack.units {
        hash.texts(&[
            (b"unit-id", &u.unit_id),
            (b"unit-term-id", &u.unit_term_id),
            (b"quantity-kind-term-id", &u.quantity_kind_term_id),
        ]);
    }
    hash.finish()
}

/// Certificate identity from every claim except the identity itself.
#[must_use]
pub fn conservation_certificate_sha256(cert: &ConservationCertificate) -> String {
    let mut hash = StableHash::new(b"norn.quantity.conservation-certificate.v2");
    hash.texts(&[
        (b"certificate-version", &cert.certificate_version),
        (b"ir-version", &cert.ir_version),
        (b"checker-version", &cert.checker_version),
        (b"pack-id", &cert.pack_id),
        (b"pack-sha256", &cert.pack_sha256),
    ]);
    hash.ontology_pin(&cert.ontology_artifact);
    hash.texts(&[
        (b"template-id", &cert.template_id),
        (b"unit-id", &cert.unit_id),
        (b"unit-term-id", &cert.unit_term_id),
        (b"quantity-kind-term-id", &cert.quantity_kind_term_id),
        (b"layer-id", &cert.layer),
    ]);
    hash.part(b"unit-precision", &[cert.unit_precision]);
    hash.texts(&[(b"constant-residual", &cert.constant_residual_unscaled)]);
    for (pid, res) in &cert.parameter_residuals_unscaled {
        hash.texts(&[(b"parameter-id", pid), (b"residual", res)]);
    }
    hash.finish()
}

/// Validates and compiles a pack into a seal accepted by the posting boundary.
pub fn seal_ledger_pack(pack: &LedgerPackIr) -> Result<LedgerPackSeal, LedgerPackValidation> {
    let (v, compiled, pack_sha256, _) = check_ledger_pack_raw(pack);
    if !v.ok {
        return Err(v);
    }
    Ok(LedgerPackSeal {
        pack_sha256,
        ontology_artifact: pack.ontology_artifact.clone(),
        unit_bindings_sha256: ledger_unit_bindings_sha256(pack),
        certificates: v.certificates,
        compiled,
    })
}

struct StableHash(Sha256);

impl StableHash {
    fn new(domain: &[u8]) -> Self {
        let mut h = Self(Sha256::new());
        h.part(b"domain", domain);
        h
    }
    fn texts(&mut self, pairs: &[(&[u8], &str)]) {
        for &(l, v) in pairs {
            self.part(l, v.as_bytes());
        }
    }
    fn ontology_pin(&mut self, pin: &LedgerOntologyArtifactPin) {
        self.texts(&[
            (b"ontology-artifact-id", &pin.artifact_id),
            (b"ontology-artifact-version", &pin.artifact_version),
            (b"ontology-artifact-sha256", &pin.artifact_sha256),
        ]);
    }
    fn part(&mut self, label: &[u8], val: &[u8]) {
        self.0.update(Sha256::digest(label));
        self.0.update(Sha256::digest(val));
    }
    fn finish(self) -> String {
        format!("{:x}", self.0.finalize())
    }
}
