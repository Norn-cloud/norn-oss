use std::collections::{BTreeMap, BTreeSet};

use norn_ir::Keyed as _;
#[allow(
    clippy::wildcard_imports,
    reason = "quantity-ledger IR vocabulary is scoped to this validator"
)]
use norn_ir::quantity_ledger::*;
use norn_ir::{Diagnostic, DiagnosticRemediation, DiagnosticSeverity};

mod boundary;
pub mod diagnostic_codes;

pub use boundary::{
    LedgerPackSeal, compile_ledger_pack, conservation_certificate_sha256, evaluate_ledger_template,
    ledger_pack_sha256, ledger_unit_bindings_sha256, seal_ledger_pack, validate_ledger_pack,
};
use diagnostic_codes as c;

pub const MAX_LEDGER_DIAGNOSTICS: usize = 64;
pub const MAX_LEDGER_DIAGNOSTIC_BYTES: usize = 64 * 1024;

macro_rules! fail {
    ($d:expr, $code:ident, $p:expr, $($msg:tt)+) => {
        $d.err(c::$code, format!($($msg)+), $p)
    };
}
pub(super) use fail;

#[derive(Default)]
pub(super) struct LedgerDiagnostics {
    artifact_id: Option<String>,
    pub(super) entries: Vec<Diagnostic>,
    json_bytes: usize,
    pub(super) truncated: bool,
}

fn serialized_json_len(value: &Diagnostic) -> usize {
    norn_ir::canonical::canonical_json_byte_len(value).unwrap_or(usize::MAX)
}

impl LedgerDiagnostics {
    pub(super) fn new(artifact_id: Option<String>) -> Self {
        Self {
            artifact_id,
            ..Self::default()
        }
    }

    pub(super) fn err(&mut self, code: &str, msg: impl Into<String>, path: impl Into<String>) {
        if self.truncated {
            return;
        }
        let d = diag(code, msg, path, self.artifact_id.clone());
        let bytes = serialized_json_len(&d);
        let next = self.json_bytes.saturating_add(bytes).saturating_add(2);
        if self.entries.len() < MAX_LEDGER_DIAGNOSTICS.saturating_sub(1)
            && next <= MAX_LEDGER_DIAGNOSTIC_BYTES.saturating_sub(256)
        {
            self.entries.push(d);
            self.json_bytes = next;
        } else {
            self.truncated = true;
            self.entries.push(diag(
                c::TOO_MANY_DIAGNOSTICS,
                "ledger validation stopped at its diagnostic limit",
                "",
                None,
            ));
        }
    }

    pub(super) fn parse_i128(&mut self, raw: &str, path: impl Into<String>) -> Option<i128> {
        let path = path.into();
        let Ok(val) = raw.parse::<i128>() else {
            fail!(self, INVALID_INTEGER, path, "invalid integer `{raw}`");
            return None;
        };
        if val.to_string() != raw {
            fail!(
                self,
                NON_CANONICAL_INTEGER,
                path,
                "integer `{raw}` must use canonical decimal form"
            );
            return None;
        }
        Some(val)
    }

    fn unique_id<'a>(
        &mut self,
        seen: &mut BTreeSet<&'a str>,
        id: &'a str,
        path: &str,
        dup_code: &str,
        what: &str,
    ) {
        if !nonempty(id) {
            self.err(c::EMPTY_ID, format!("{what} id must be non-empty"), path);
        } else if !seen.insert(id) {
            self.err(dup_code, format!("duplicate {what} `{id}`"), path);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledLedgerPack {
    pub pack_id: String,
    pub templates: BTreeMap<String, CompiledLedgerTemplate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledLedgerTemplate {
    pub template_id: String,
    parameters: BTreeMap<String, ParameterModel>,
    pub legs: Vec<CompiledLedgerLeg>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledLedgerLeg {
    pub leg_id: String,
    pub account_id: String,
    pub unit_id: String,
    pub layer: String,
    pub unit_precision: u8,
    amount: NormalizedLinear,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ParameterModel {
    scale: u8,
    min_unscaled: i128,
    max_unscaled: i128,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct NormalizedLinear {
    constant: i128,
    coefficients: BTreeMap<String, i128>,
}

#[derive(Default)]
struct AmountBounds {
    lo: i128,
    hi: i128,
}

impl NormalizedLinear {
    fn checked_bounds(&self, params: &BTreeMap<String, ParameterModel>) -> Option<AmountBounds> {
        let (mut lo, mut hi) = (self.constant, self.constant);
        for (id, coefficient) in &self.coefficients {
            let parameter = params.get(id)?;
            let a = coefficient.checked_mul(parameter.min_unscaled)?;
            let b = coefficient.checked_mul(parameter.max_unscaled)?;
            lo = lo.checked_add(a.min(b))?;
            hi = hi.checked_add(a.max(b))?;
        }
        Some(AmountBounds { lo, hi })
    }
}

#[derive(Default)]
struct Partition {
    residual: NormalizedLinear,
    prefix: AmountBounds,
}

impl Partition {
    fn checked_prefix(
        &self,
        amount: &NormalizedLinear,
        params: &BTreeMap<String, ParameterModel>,
        leg: &AmountBounds,
    ) -> Option<AmountBounds> {
        let mut cancellation = 0_u128;
        for (id, coefficient) in &amount.coefficients {
            let Some(previous) = self.residual.coefficients.get(id) else {
                continue;
            };
            if previous.is_negative() != coefficient.is_negative() {
                let parameter = params.get(id)?;
                let width = parameter.max_unscaled.abs_diff(parameter.min_unscaled);
                let opposed = previous.unsigned_abs().min(coefficient.unsigned_abs());
                cancellation = cancellation.checked_add(opposed.checked_mul(width)?)?;
            }
        }
        Some(AmountBounds {
            lo: self
                .prefix
                .lo
                .checked_add_unsigned(cancellation)?
                .checked_add(leg.lo)?,
            hi: self
                .prefix
                .hi
                .checked_sub_unsigned(cancellation)?
                .checked_add(leg.hi)?,
        })
    }

    fn append(
        &mut self,
        amount: &NormalizedLinear,
        params: &BTreeMap<String, ParameterModel>,
        leg: &str,
        path: &str,
        d: &mut LedgerDiagnostics,
    ) {
        if let Some(bounds) = amount.checked_bounds(params) {
            if let Some(next) = self.checked_prefix(amount, params, &bounds) {
                self.prefix = next;
            } else {
                d.err(c::BOUND_OVERFLOW, format!("runtime partition prefix through leg `{leg}` can overflow i128 at declared parameter bounds"), path);
            }
        } else {
            d.err(
                c::BOUND_OVERFLOW,
                format!("leg `{leg}` amount can overflow i128 at declared parameter bounds"),
                path,
            );
        }
        let entry = &mut self.residual;
        if let Some(sum) = entry.constant.checked_add(amount.constant) {
            entry.constant = sum;
        } else {
            d.err(c::RESIDUAL_OVERFLOW, "constant residual overflowed", path);
        }
        for (pid, &coeff) in &amount.coefficients {
            let prev = entry.coefficients.get(pid).copied().unwrap_or(0);
            if let Some(sum) = prev.checked_add(coeff) {
                entry.coefficients.insert(pid.clone(), sum);
            } else {
                d.err(
                    c::RESIDUAL_OVERFLOW,
                    "coefficient residual overflowed",
                    path,
                );
            }
        }
    }
}

pub(super) fn check_ledger_pack_raw(
    pack: &LedgerPackIr,
) -> (LedgerPackValidation, CompiledLedgerPack, String, bool) {
    let mut d = LedgerDiagnostics::new(nonempty(&pack.pack_id).then(|| pack.pack_id.clone()));
    let sha = ledger_pack_sha256(pack);

    if pack.ir_version != LEDGER_PACK_IR_VERSION {
        fail!(
            d,
            UNSUPPORTED_IR_VERSION,
            "irVersion",
            "unsupported ledger pack IR version `{}`",
            pack.ir_version
        );
    }
    if d.artifact_id.is_none() {
        d.err(c::EMPTY_PACK_ID, "packId must be non-empty", "packId");
    }
    check_pin(&pack.ontology_artifact, &mut d);
    for (empty, code, what, path) in [
        (pack.units.is_empty(), c::NO_UNITS, "unit", "units"),
        (
            pack.accounts.is_empty(),
            c::NO_ACCOUNTS,
            "account",
            "accounts",
        ),
        (pack.layers.is_empty(), c::NO_LAYERS, "layer", "layers"),
        (
            pack.templates.is_empty(),
            c::NO_TEMPLATES,
            "template",
            "templates",
        ),
    ] {
        if empty {
            d.err(code, format!("at least one {what} is required"), path);
        }
    }

    let units = check_units(pack, &mut d);
    let accounts = check_accounts(pack, &units, &mut d);
    let mut layers = BTreeSet::new();
    for (i, layer) in pack.layers.iter().enumerate() {
        d.unique_id(
            &mut layers,
            &layer.layer_id,
            &format!("layers[{i}]"),
            c::DUPLICATE_LAYER,
            "layer",
        );
    }

    let (mut tids, mut certs, mut compiled) = (BTreeSet::new(), Vec::new(), BTreeMap::new());
    for (idx, tpl) in pack.templates.iter().enumerate() {
        if d.truncated {
            break;
        }
        let ct = check_template(
            pack, &sha, &units, &accounts, &layers, idx, tpl, &mut tids, &mut certs, &mut d,
        );
        compiled.insert(tpl.template_id.clone(), ct);
    }
    let ok = d.entries.is_empty();
    let trunc = d.truncated;
    if !ok {
        certs.clear();
    }
    (
        LedgerPackValidation {
            ok,
            diagnostics: d.entries,
            certificates: certs,
        },
        CompiledLedgerPack {
            pack_id: pack.pack_id.clone(),
            templates: compiled,
        },
        sha,
        trunc,
    )
}

fn check_pin(pin: &LedgerOntologyArtifactPin, d: &mut LedgerDiagnostics) {
    if !nonempty(&pin.artifact_id) {
        d.err(
            c::EMPTY_ONTOLOGY_ARTIFACT_ID,
            "ontology artifactId must be non-empty",
            "ontologyArtifact.artifactId",
        );
    } else if pin
        .artifact_id
        .bytes()
        .any(|b| b.is_ascii_whitespace() || b == b'*')
    {
        d.err(
            c::NON_EXACT_ONTOLOGY_ARTIFACT_ID,
            "ontology artifactId must be exact",
            "ontologyArtifact.artifactId",
        );
    }
    if !nonempty(&pin.artifact_version) {
        d.err(
            c::EMPTY_ONTOLOGY_ARTIFACT_VERSION,
            "ontology artifactVersion must be non-empty",
            "ontologyArtifact.artifactVersion",
        );
    } else if pin
        .artifact_version
        .bytes()
        .any(|b| b.is_ascii_whitespace() || b"*^~<>=,".contains(&b))
    {
        d.err(
            c::NON_EXACT_ONTOLOGY_ARTIFACT_VERSION,
            "ontology artifactVersion must be exact",
            "ontologyArtifact.artifactVersion",
        );
    }
    if !is_canonical_sha256(&pin.artifact_sha256) {
        d.err(
            c::INVALID_ONTOLOGY_ARTIFACT_SHA256,
            "ontology artifactSha256 must be 64 lowercase hex chars",
            "ontologyArtifact.artifactSha256",
        );
    }
}

fn check_units<'a>(
    pack: &'a LedgerPackIr,
    d: &mut LedgerDiagnostics,
) -> BTreeMap<&'a str, &'a LedgerUnitIr> {
    let mut ids = BTreeSet::new();
    let mut terms = BTreeSet::new();
    let mut out = BTreeMap::new();
    for (i, u) in pack.units.iter().enumerate() {
        let p = format!("units[{i}]");
        d.unique_id(
            &mut ids,
            &u.unit_id,
            &format!("{p}.unitId"),
            c::DUPLICATE_UNIT,
            "unit",
        );
        if !nonempty(&u.unit_term_id) {
            d.err(
                c::EMPTY_UNIT_TERM,
                "unitTermId must be non-empty",
                format!("{p}.unitTermId"),
            );
        } else if !terms.insert(u.unit_term_id.as_str()) {
            d.err(
                c::DUPLICATE_UNIT_TERM,
                "duplicate unitTermId",
                format!("{p}.unitTermId"),
            );
        }
        if !nonempty(&u.quantity_kind_term_id) {
            d.err(
                c::EMPTY_QUANTITY_KIND_TERM,
                "quantityKindTermId must be non-empty",
                format!("{p}.quantityKindTermId"),
            );
        }
        if u.precision > MAX_LEDGER_SCALE {
            d.err(
                c::UNIT_SCALE_OUT_OF_RANGE,
                "unit precision out of range",
                format!("{p}.precision"),
            );
        }
        out.insert(u.unit_id.as_str(), u);
    }
    out
}

fn check_accounts<'a>(
    pack: &'a LedgerPackIr,
    units: &BTreeMap<&'a str, &'a LedgerUnitIr>,
    d: &mut LedgerDiagnostics,
) -> BTreeMap<&'a str, BTreeSet<&'a str>> {
    let mut ids = BTreeSet::new();
    let mut out = BTreeMap::new();
    for (i, a) in pack.accounts.iter().enumerate() {
        let p = format!("accounts[{i}]");
        d.unique_id(
            &mut ids,
            &a.account_id,
            &format!("{p}.accountId"),
            c::DUPLICATE_ACCOUNT,
            "account",
        );
        if a.allowed_unit_ids.is_empty() {
            d.err(
                c::ACCOUNT_NO_UNITS,
                "account must allow at least one unit",
                format!("{p}.allowedUnitIds"),
            );
        }
        let mut allowed = BTreeSet::new();
        for (ui, uid) in a.allowed_unit_ids.iter().enumerate() {
            let up = format!("{p}.allowedUnitIds[{ui}]");
            if !allowed.insert(uid.as_str()) {
                d.err(
                    c::ACCOUNT_DUPLICATE_UNIT,
                    format!("duplicate unit `{uid}`"),
                    &up,
                );
            } else if !units.contains_key(uid.as_str()) {
                d.err(
                    c::ACCOUNT_UNKNOWN_UNIT,
                    format!("unknown unit `{uid}`"),
                    &up,
                );
            }
        }
        out.insert(a.account_id.as_str(), allowed);
    }
    out
}

#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "template validation binds pack context and checks legs atomically"
)]
fn check_template<'a>(
    pack: &'a LedgerPackIr,
    sha: &str,
    units: &BTreeMap<&'a str, &'a LedgerUnitIr>,
    accounts: &BTreeMap<&'a str, BTreeSet<&'a str>>,
    layers: &BTreeSet<&'a str>,
    idx: usize,
    tpl: &'a LedgerTemplateIr,
    tids: &mut BTreeSet<&'a str>,
    certs: &mut Vec<ConservationCertificate>,
    d: &mut LedgerDiagnostics,
) -> CompiledLedgerTemplate {
    let tp = format!("templates[{idx}]");
    d.unique_id(
        tids,
        &tpl.template_id,
        &format!("{tp}.templateId"),
        c::DUPLICATE_TEMPLATE,
        "template",
    );
    if tpl.legs.len() < 2 {
        d.err(
            c::TOO_FEW_LEGS,
            "template requires at least two legs",
            format!("{tp}.legs"),
        );
    }
    let mut params = BTreeMap::new();
    let mut pids = BTreeSet::new();
    for (pi, p) in tpl.parameters.iter().enumerate() {
        let pp = format!("{tp}.parameters[{pi}]");
        d.unique_id(
            &mut pids,
            &p.parameter_id,
            &format!("{pp}.parameterId"),
            c::DUPLICATE_PARAMETER,
            "parameter",
        );
        if p.scale > MAX_LEDGER_SCALE {
            d.err(
                c::PARAMETER_SCALE_OUT_OF_RANGE,
                "parameter scale out of range",
                format!("{pp}.scale"),
            );
        }
        let min = d.parse_i128(&p.min_unscaled, format!("{pp}.minUnscaled"));
        let max = d.parse_i128(&p.max_unscaled, format!("{pp}.maxUnscaled"));
        if let (Some(min_unscaled), Some(max_unscaled)) = (min, max) {
            if min_unscaled > max_unscaled {
                d.err(
                    c::INVALID_BOUNDS,
                    "parameter minUnscaled exceeds maxUnscaled",
                    format!("{pp}.minUnscaled"),
                );
            } else {
                params.insert(
                    p.parameter_id.clone(),
                    ParameterModel {
                        scale: p.scale,
                        min_unscaled,
                        max_unscaled,
                    },
                );
            }
        }
    }

    let mut leg_ids = BTreeSet::new();
    let mut legs = Vec::new();
    let mut residuals: BTreeMap<(&str, &str), Partition> = BTreeMap::new();
    for (li, leg) in tpl.legs.iter().enumerate() {
        let lp = format!("{tp}.legs[{li}]");
        d.unique_id(
            &mut leg_ids,
            &leg.leg_id,
            &format!("{lp}.legId"),
            c::DUPLICATE_LEG,
            "leg",
        );
        let Some(unit) = units.get(leg.unit_id.as_str()).copied() else {
            d.err(
                c::UNKNOWN_UNIT,
                format!("unknown unit `{}`", leg.unit_id),
                format!("{lp}.unitId"),
            );
            continue;
        };
        match accounts.get(leg.account_id.as_str()) {
            None => d.err(
                c::UNKNOWN_ACCOUNT,
                format!("unknown account `{}`", leg.account_id),
                format!("{lp}.accountId"),
            ),
            Some(allowed) if !allowed.contains(leg.unit_id.as_str()) => {
                d.err(
                    c::ACCOUNT_UNIT_MISMATCH,
                    "account does not permit unit",
                    format!("{lp}.unitId"),
                );
            }
            Some(_) => {}
        }
        if !nonempty(&leg.layer) {
            d.err(
                c::EMPTY_LAYER,
                "layer must be non-empty",
                format!("{lp}.layer"),
            );
        } else if !layers.contains(leg.layer.as_str()) {
            d.err(
                c::UNKNOWN_LAYER,
                format!("unknown layer `{}`", leg.layer),
                format!("{lp}.layer"),
            );
        }
        let Some(norm) = normalize_amount(
            &leg.amount,
            unit.precision,
            &params,
            &format!("{lp}.amount"),
            d,
        ) else {
            continue;
        };
        residuals
            .entry((leg.unit_id.as_str(), leg.layer.as_str()))
            .or_default()
            .append(&norm, &params, &leg.leg_id, &lp, d);
        legs.push(CompiledLedgerLeg {
            leg_id: leg.leg_id.clone(),
            account_id: leg.account_id.clone(),
            unit_id: leg.unit_id.clone(),
            layer: leg.layer.clone(),
            unit_precision: unit.precision,
            amount: norm,
        });
    }

    for ((uid, layer), Partition { residual: res, .. }) in residuals {
        if res.constant != 0 {
            d.err(
                c::UNBALANCED_CONSTANT,
                format!("constant residual {} for `{uid}`/`{layer}`", res.constant),
                &tp,
            );
        }
        for (pid, &coeff) in &res.coefficients {
            if coeff != 0 {
                d.err(
                    c::UNBALANCED_COEFFICIENT,
                    format!("parameter `{pid}` residual {coeff} for `{uid}`/`{layer}`"),
                    &tp,
                );
            }
        }
        if let Some(unit) = units.get(uid) {
            let mut cert = ConservationCertificate {
                certificate_version: CONSERVATION_CERTIFICATE_VERSION.to_owned(),
                ir_version: pack.ir_version.clone(),
                checker_version: LEDGER_PACK_CHECKER_VERSION.to_owned(),
                pack_id: pack.pack_id.clone(),
                pack_sha256: sha.to_owned(),
                ontology_artifact: pack.ontology_artifact.clone(),
                template_id: tpl.template_id.clone(),
                unit_id: uid.to_owned(),
                unit_term_id: unit.unit_term_id.clone(),
                quantity_kind_term_id: unit.quantity_kind_term_id.clone(),
                layer: layer.to_owned(),
                unit_precision: unit.precision,
                constant_residual_unscaled: res.constant.to_string(),
                parameter_residuals_unscaled: res
                    .coefficients
                    .into_iter()
                    .map(|(k, v)| (k, v.to_string()))
                    .keyed(),
                certificate_sha256: String::new(),
            };
            cert.certificate_sha256 = conservation_certificate_sha256(&cert);
            certs.push(cert);
        }
    }

    CompiledLedgerTemplate {
        template_id: tpl.template_id.clone(),
        parameters: params,
        legs,
    }
}

fn normalize_amount(
    expr: &LinearAmountIr,
    unit_precision: u8,
    params: &BTreeMap<String, ParameterModel>,
    path: &str,
    d: &mut LedgerDiagnostics,
) -> Option<NormalizedLinear> {
    if expr.result_scale > MAX_LEDGER_SCALE {
        d.err(
            c::RESULT_SCALE_OUT_OF_RANGE,
            "resultScale out of range",
            format!("{path}.resultScale"),
        );
        return None;
    }
    if expr.result_scale > unit_precision {
        d.err(
            c::RESULT_SCALE_EXCEEDS_UNIT,
            "resultScale exceeds unit storedPrecision",
            format!("{path}.resultScale"),
        );
        return None;
    }
    if expr.constant_scale > expr.result_scale {
        d.err(
            c::CONSTANT_SCALE_EXCEEDS_RESULT,
            "constantScale exceeds resultScale",
            format!("{path}.constantScale"),
        );
        return None;
    }
    let raw_const = d.parse_i128(&expr.constant_unscaled, format!("{path}.constantUnscaled"))?;
    let const_factor = checked_pow10(unit_precision.saturating_sub(expr.constant_scale))?;
    let Some(constant) = raw_const.checked_mul(const_factor) else {
        d.err(
            c::NORMALIZATION_OVERFLOW,
            "constant normalization overflowed",
            path,
        );
        return None;
    };
    let mut coefficients = BTreeMap::new();
    for (ti, term) in expr.terms.iter().enumerate() {
        let tp = format!("{path}.terms[{ti}]");
        let Some(p) = params.get(&term.parameter_id) else {
            d.err(
                c::UNKNOWN_PARAMETER,
                format!("unknown parameter `{}`", term.parameter_id),
                format!("{tp}.parameterId"),
            );
            continue;
        };
        let combined = term.coefficient_scale.saturating_add(p.scale);
        if combined > expr.result_scale {
            d.err(
                c::TERM_SCALE_EXCEEDS_RESULT,
                "term scale exceeds resultScale",
                &tp,
            );
            continue;
        }
        let Some(raw_coeff) = d.parse_i128(
            &term.coefficient_unscaled,
            format!("{tp}.coefficientUnscaled"),
        ) else {
            continue;
        };
        let Some(factor) = checked_pow10(unit_precision.saturating_sub(combined)) else {
            d.err(
                c::NORMALIZATION_OVERFLOW,
                "term scale factor overflowed",
                &tp,
            );
            continue;
        };
        let Some(norm_coeff) = raw_coeff.checked_mul(factor) else {
            d.err(
                c::NORMALIZATION_OVERFLOW,
                "term coefficient overflowed",
                &tp,
            );
            continue;
        };
        if coefficients
            .insert(term.parameter_id.clone(), norm_coeff)
            .is_some()
        {
            d.err(
                c::DUPLICATE_TERM,
                format!("duplicate term for `{}`", term.parameter_id),
                format!("{tp}.parameterId"),
            );
        }
    }
    Some(NormalizedLinear {
        constant,
        coefficients,
    })
}

pub(super) fn nonempty(s: &str) -> bool {
    !s.is_empty() && s.trim() == s
}

pub(super) fn has_str(set: &BTreeSet<&str>, key: &str) -> bool {
    set.contains(key)
}

pub(super) fn is_canonical_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub(super) fn diag(
    code: &str,
    msg: impl Into<String>,
    path: impl Into<String>,
    artifact_id: Option<String>,
) -> Diagnostic {
    Diagnostic {
        code: code.to_owned(),
        severity: DiagnosticSeverity::Error,
        message: msg.into(),
        artifact_id,
        path: Some(path.into()),
        remediation: Some(DiagnosticRemediation::FixDefinition),
    }
}
