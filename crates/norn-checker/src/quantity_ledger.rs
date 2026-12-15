//! Pure seal-time validation for conserved-quantity ledger packs.

use std::collections::{BTreeMap, BTreeSet};

#[allow(
    clippy::wildcard_imports,
    reason = "moved verbatim from norn-ir, where every quantity-ledger IR type was in scope"
)]
use norn_ir::quantity_ledger::*;
use norn_ir::{Diagnostic, DiagnosticRemediation, DiagnosticSeverity};

mod amount;
mod boundary;
mod change_bounds;
mod declaration;
pub mod diagnostic_codes;

use amount::{normalize_amount, validate_runtime_prefix_bounds};
pub(crate) use boundary::normalize_ledger_pack_for_conservation;
pub use boundary::{
    LedgerPackSeal, classify_quantity_replay, compile_ledger_pack, conservation_certificate_sha256,
    evaluate_ledger_template, ledger_pack_sha256, ledger_unit_bindings_sha256,
    prepare_quantity_posting, seal_ledger_pack, validate_ledger_pack,
    verify_conservation_certificate, verify_quantity_commit_observation,
};
pub use change_bounds::{BalanceSlice, ChangeBounds};
pub use declaration::bound_declaration;
use diagnostic_codes as c;
pub use norn_ir::quantity_ledger::lower_ledger_amount_expression;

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

impl LedgerDiagnostics {
    pub(super) fn new(artifact_id: Option<String>) -> Self {
        Self {
            artifact_id,
            ..Self::default()
        }
    }

    pub(super) fn err(&mut self, code: &str, message: impl Into<String>, path: impl Into<String>) {
        self.push(diag(code, message, path, self.artifact_id.clone()));
    }

    pub(super) fn id(&mut self, value: &str, path: impl Into<String>) {
        if !nonempty(value) {
            self.err(
                c::EMPTY_ID,
                "identifier must be non-empty and contain no surrounding whitespace",
                path,
            );
        }
    }

    fn unique_id<'a>(
        &mut self,
        seen: &mut BTreeSet<&'a str>,
        val: &'a str,
        path: &str,
        dup: &str,
        what: &str,
    ) {
        self.id(val, path);
        if !seen.insert(val) {
            self.err(dup, format!("duplicate {what} id `{val}`"), path);
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "validates one exact-identity field with empty and invalid codes"
    )]
    fn exact(
        &mut self,
        val: &str,
        forbid: &[u8],
        ec: &str,
        bc: &str,
        what: &str,
        bad: &str,
        path: &str,
    ) -> bool {
        if !nonempty(val) {
            self.err(ec, format!("{what} must be non-empty and canonical"), path);
            false
        } else if !exact_identity(val, forbid) {
            self.err(bc, format!("{what} must be {bad}"), path);
            false
        } else {
            true
        }
    }

    pub(super) fn parse_i128(&mut self, value: &str, path: impl Into<String>) -> Option<i128> {
        let Ok(parsed) = value.parse::<i128>() else {
            fail!(
                self,
                INVALID_INTEGER,
                path,
                "`{value}` is not a signed i128 decimal integer"
            );
            return None;
        };
        if parsed.to_string() != value {
            fail!(
                self,
                NON_CANONICAL_INTEGER,
                path,
                "`{value}` is not the canonical decimal encoding `{parsed}`"
            );
            return None;
        }
        Some(parsed)
    }

    fn push(&mut self, d: Diagnostic) {
        const RESERVE: usize = 512;
        if self.truncated {
            return;
        }
        let rem = MAX_LEDGER_DIAGNOSTIC_BYTES - RESERVE;
        let est = d
            .code
            .len()
            .saturating_add(d.message.len())
            .saturating_add(d.path.as_ref().map_or(0, String::len))
            .saturating_add(d.artifact_id.as_ref().map_or(0, String::len));
        let bytes = if est > rem {
            usize::MAX
        } else {
            serde_json::to_string(&d).map_or(usize::MAX, |j| j.len())
        };
        let next = self
            .json_bytes
            .max(2)
            .saturating_add(bytes)
            .saturating_add(1);
        if self.entries.len() < MAX_LEDGER_DIAGNOSTICS - 1 && next <= rem {
            self.entries.push(d);
            self.json_bytes = next;
        } else {
            self.truncated = true;
            self.entries.push(diag(
                c::TOO_MANY_DIAGNOSTICS,
                "ledger validation stopped at its diagnostic count or byte limit",
                "",
                None,
            ));
        }
    }
}

/// Successfully normalized pack consumed by the exact runtime evaluator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledLedgerPack {
    pub pack_id: String,
    pub templates: BTreeMap<String, CompiledLedgerTemplate>,
}

/// One checked template with exact parameter premises and fixed legs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledLedgerTemplate {
    pub template_id: String,
    parameters: BTreeMap<String, ParameterModel>,
    pub legs: Vec<CompiledLedgerLeg>,
}

/// Leg normalized to its unit's canonical stored precision.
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

struct PackCtx<'a> {
    pack: &'a LedgerPackIr,
    sha: &'a str,
    units: &'a BTreeMap<&'a str, &'a LedgerUnitIr>,
    accounts: &'a BTreeMap<&'a str, BTreeSet<&'a str>>,
    layers: &'a BTreeSet<&'a str>,
}

fn check_ledger_pack_raw(
    pack: &LedgerPackIr,
) -> (LedgerPackValidation, CompiledLedgerPack, String, bool) {
    let mut d = LedgerDiagnostics::new(nonempty(&pack.pack_id).then(|| pack.pack_id.clone()));
    let sha = ledger_pack_sha256(pack);
    validate_pack_header(pack, &mut d);
    let units = validate_units(pack, &mut d);
    let accounts = validate_accounts(pack, &units, &mut d);
    let layers = validate_layers(pack, &mut d);
    let (mut tids, mut certs, mut compiled) = (BTreeSet::new(), Vec::new(), BTreeMap::new());
    let ctx = PackCtx {
        pack,
        sha: &sha,
        units: &units,
        accounts: &accounts,
        layers: &layers,
    };
    for (idx, tpl) in pack.templates.iter().enumerate() {
        if d.truncated {
            break;
        }
        let ct = validate_template(&ctx, idx, tpl, &mut tids, &mut certs, &mut d);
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

fn validate_pack_header(pack: &LedgerPackIr, d: &mut LedgerDiagnostics) {
    if pack.ir_version != LEDGER_PACK_IR_VERSION {
        fail!(
            d,
            UNSUPPORTED_IR_VERSION,
            "irVersion",
            "unsupported ledger pack IR version `{}`; expected `{LEDGER_PACK_IR_VERSION}`",
            pack.ir_version
        );
    }
    if d.artifact_id.is_none() {
        d.err(c::EMPTY_PACK_ID, "packId must be non-empty", "packId");
    }
    let pin = &pack.ontology_artifact;
    d.exact(
        &pin.artifact_id,
        b"*",
        c::EMPTY_ONTOLOGY_ARTIFACT_ID,
        c::NON_EXACT_ONTOLOGY_ARTIFACT_ID,
        "ontology artifactId",
        "one exact identity without whitespace or wildcards",
        "ontologyArtifact.artifactId",
    );
    d.exact(
        &pin.artifact_version,
        b"*^~<>=,",
        c::EMPTY_ONTOLOGY_ARTIFACT_VERSION,
        c::NON_EXACT_ONTOLOGY_ARTIFACT_VERSION,
        "ontology artifactVersion",
        "one exact version, not a range or wildcard",
        "ontologyArtifact.artifactVersion",
    );
    if !is_canonical_sha256(&pin.artifact_sha256) {
        d.err(
            c::INVALID_ONTOLOGY_ARTIFACT_SHA256,
            "ontology artifactSha256 must be exactly 64 lowercase hexadecimal characters",
            "ontologyArtifact.artifactSha256",
        );
    }
    for (empty, code, what, path) in [
        (
            pack.units.is_empty(),
            c::NO_UNITS,
            "conserved unit",
            "units",
        ),
        (
            pack.accounts.is_empty(),
            c::NO_ACCOUNTS,
            "posting account",
            "accounts",
        ),
        (
            pack.layers.is_empty(),
            c::NO_LAYERS,
            "declared balance layer",
            "layers",
        ),
        (
            pack.templates.is_empty(),
            c::NO_TEMPLATES,
            "transaction template",
            "templates",
        ),
    ] {
        if empty {
            d.err(code, format!("at least one {what} is required"), path);
        }
    }
}

fn validate_template<'a>(
    ctx: &PackCtx<'a>,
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
            "a conserved transaction template requires at least two legs",
            format!("{tp}.legs"),
        );
    }
    let params = validate_parameters(tpl, &tp, d);
    let (mut leg_ids, mut legs, mut residuals) = (BTreeSet::new(), Vec::new(), BTreeMap::new());
    for (li, leg) in tpl.legs.iter().enumerate() {
        if d.truncated {
            break;
        }
        let lp = format!("{tp}.legs[{li}]");
        if let Some(cl) = validate_leg(ctx, leg, &lp, &params, &mut leg_ids, d) {
            let norm = cl.amount.clone();
            legs.push(cl);
            accumulate_leg_residual(leg, &lp, norm, &params, &mut residuals, d);
        }
    }
    finalize_template_residuals(ctx, tpl, &tp, residuals, certs, d);
    CompiledLedgerTemplate {
        template_id: tpl.template_id.clone(),
        parameters: params,
        legs,
    }
}

fn validate_leg<'a>(
    ctx: &PackCtx<'a>,
    leg: &'a LedgerLegIr,
    lp: &str,
    params: &BTreeMap<String, ParameterModel>,
    leg_ids: &mut BTreeSet<&'a str>,
    d: &mut LedgerDiagnostics,
) -> Option<CompiledLedgerLeg> {
    d.unique_id(
        leg_ids,
        &leg.leg_id,
        &format!("{lp}.legId"),
        c::DUPLICATE_LEG,
        "leg",
    );
    d.id(&leg.account_id, format!("{lp}.accountId"));
    match ctx.accounts.get(leg.account_id.as_str()) {
        None => fail!(
            d,
            UNKNOWN_ACCOUNT,
            format!("{lp}.accountId"),
            "unknown account `{}`",
            leg.account_id
        ),
        Some(allowed) if !has_str(allowed, &leg.unit_id) => fail!(
            d,
            ACCOUNT_UNIT_MISMATCH,
            format!("{lp}.unitId"),
            "account `{}` does not admit unit `{}`",
            leg.account_id,
            leg.unit_id
        ),
        Some(_) => {}
    }
    if !nonempty(&leg.layer) {
        d.err(
            c::EMPTY_LAYER,
            "layer must be non-empty",
            format!("{lp}.layer"),
        );
    } else if !has_str(ctx.layers, &leg.layer) {
        fail!(
            d,
            UNKNOWN_LAYER,
            format!("{lp}.layer"),
            "unknown layer `{}`",
            leg.layer
        );
    }
    let Some(unit) = ctx.units.get(leg.unit_id.as_str()) else {
        fail!(
            d,
            UNKNOWN_UNIT,
            format!("{lp}.unitId"),
            "unknown unit `{}`",
            leg.unit_id
        );
        return None;
    };
    let amount = normalize_amount(
        &leg.amount,
        unit.precision,
        params,
        &format!("{lp}.amount"),
        d,
    )?;
    Some(CompiledLedgerLeg {
        leg_id: leg.leg_id.clone(),
        account_id: leg.account_id.clone(),
        unit_id: leg.unit_id.clone(),
        layer: leg.layer.clone(),
        unit_precision: unit.precision,
        amount,
    })
}

fn accumulate_leg_residual(
    leg: &LedgerLegIr,
    lp: &str,
    norm: NormalizedLinear,
    params: &BTreeMap<String, ParameterModel>,
    residuals: &mut BTreeMap<(String, String), NormalizedLinear>,
    d: &mut LedgerDiagnostics,
) {
    let res = residuals
        .entry((leg.unit_id.clone(), leg.layer.clone()))
        .or_default();
    let mut ok = true;
    if let Some(sum) = res.constant.checked_add(norm.constant) {
        res.constant = sum;
    } else {
        ok = false;
        d.err(
            c::RESIDUAL_OVERFLOW,
            "constant residual overflowed i128 while combining legs",
            format!("{lp}.amount.constantUnscaled"),
        );
    }
    for (pid, coeff) in norm.coefficients {
        if d.truncated {
            break;
        }
        let prev = res.coefficients.get(&pid).copied().unwrap_or(0);
        if let Some(sum) = prev.checked_add(coeff) {
            res.coefficients.insert(pid, sum);
        } else {
            ok = false;
            d.err(
                c::RESIDUAL_OVERFLOW,
                "parameter coefficient residual overflowed i128 while combining legs",
                format!("{lp}.amount.terms"),
            );
        }
    }
    if ok {
        validate_runtime_prefix_bounds(res, params, &leg.leg_id, &format!("{lp}.amount"), d);
    }
}

fn finalize_template_residuals(
    ctx: &PackCtx<'_>,
    tpl: &LedgerTemplateIr,
    tp: &str,
    residuals: BTreeMap<(String, String), NormalizedLinear>,
    certs: &mut Vec<ConservationCertificate>,
    d: &mut LedgerDiagnostics,
) {
    for ((uid, layer), res) in residuals {
        if d.truncated {
            break;
        }
        if res.constant != 0 {
            fail!(
                d,
                UNBALANCED_CONSTANT,
                tp,
                "template `{}` has constant residual {} for unit `{uid}` layer `{layer}`",
                tpl.template_id,
                res.constant
            );
        }
        for (pid, coeff) in &res.coefficients {
            if d.truncated {
                break;
            }
            if *coeff != 0 {
                fail!(
                    d,
                    UNBALANCED_COEFFICIENT,
                    tp,
                    "template `{}` has coefficient residual {coeff} for parameter `{pid}`, unit `{uid}`, layer `{layer}`",
                    tpl.template_id
                );
            }
        }
        if res.constant == 0 && res.coefficients.values().all(|&v| v == 0) {
            let unit = ctx.units.get(uid.as_str()).copied();
            let mut cert = ConservationCertificate {
                certificate_version: CONSERVATION_CERTIFICATE_VERSION.to_string(),
                certificate_sha256: String::new(),
                ir_version: ctx.pack.ir_version.clone(),
                checker_version: LEDGER_PACK_CHECKER_VERSION.to_string(),
                pack_id: ctx.pack.pack_id.clone(),
                pack_sha256: ctx.sha.to_string(),
                ontology_artifact: ctx.pack.ontology_artifact.clone(),
                template_id: tpl.template_id.clone(),
                unit_id: uid,
                unit_term_id: unit.map_or_else(String::new, |u| u.unit_term_id.clone()),
                quantity_kind_term_id: unit
                    .map_or_else(String::new, |u| u.quantity_kind_term_id.clone()),
                layer,
                unit_precision: unit.map_or(0, |u| u.precision),
                constant_residual_unscaled: "0".to_string(),
                parameter_residuals_unscaled: res
                    .coefficients
                    .into_iter()
                    .map(|(k, v)| (k, v.to_string()))
                    .collect(),
            };
            cert.certificate_sha256 = conservation_certificate_sha256(&cert);
            certs.push(cert);
        }
    }
}

fn validate_layers<'a>(pack: &'a LedgerPackIr, d: &mut LedgerDiagnostics) -> BTreeSet<&'a str> {
    let mut layers = BTreeSet::new();
    for (i, l) in pack.layers.iter().enumerate() {
        if d.truncated {
            break;
        }
        d.unique_id(
            &mut layers,
            &l.layer_id,
            &format!("layers[{i}].layerId"),
            c::DUPLICATE_LAYER,
            "layer",
        );
    }
    layers
}

fn validate_accounts<'a>(
    pack: &'a LedgerPackIr,
    units: &BTreeMap<&str, &LedgerUnitIr>,
    d: &mut LedgerDiagnostics,
) -> BTreeMap<&'a str, BTreeSet<&'a str>> {
    let mut accounts = BTreeMap::new();
    for (ai, acct) in pack.accounts.iter().enumerate() {
        if d.truncated {
            break;
        }
        let ap = format!("accounts[{ai}]");
        d.id(&acct.account_id, format!("{ap}.accountId"));
        if acct.allowed_unit_ids.is_empty() {
            fail!(
                d,
                ACCOUNT_NO_UNITS,
                format!("{ap}.allowedUnitIds"),
                "account `{}` must admit at least one unit",
                acct.account_id
            );
        }
        let mut allowed = BTreeSet::new();
        for (ui, uid) in acct.allowed_unit_ids.iter().enumerate() {
            if d.truncated {
                break;
            }
            let up = format!("{ap}.allowedUnitIds[{ui}]");
            d.id(uid, &up);
            if !allowed.insert(uid.as_str()) {
                fail!(
                    d,
                    ACCOUNT_DUPLICATE_UNIT,
                    &up,
                    "account `{}` declares unit `{uid}` more than once",
                    acct.account_id
                );
            }
            if !units.contains_key(uid.as_str()) {
                fail!(
                    d,
                    ACCOUNT_UNKNOWN_UNIT,
                    up,
                    "account `{}` references unknown unit `{uid}`",
                    acct.account_id
                );
            }
        }
        if accounts.insert(acct.account_id.as_str(), allowed).is_some() {
            fail!(
                d,
                DUPLICATE_ACCOUNT,
                format!("{ap}.accountId"),
                "duplicate account id `{}`",
                acct.account_id
            );
        }
    }
    accounts
}

fn validate_units<'a>(
    pack: &'a LedgerPackIr,
    d: &mut LedgerDiagnostics,
) -> BTreeMap<&'a str, &'a LedgerUnitIr> {
    let (mut units, mut uterms, mut qterms) = (BTreeMap::new(), BTreeSet::new(), BTreeSet::new());
    let term_bad = "one exact term identity without whitespace or wildcards";
    for (i, u) in pack.units.iter().enumerate() {
        if d.truncated {
            break;
        }
        let p = format!("units[{i}]");
        d.id(&u.unit_id, format!("{p}.unitId"));
        if d.exact(
            &u.unit_term_id,
            b"*",
            c::EMPTY_UNIT_TERM,
            c::INVALID_UNIT_TERM,
            "unitTermId",
            term_bad,
            &format!("{p}.unitTermId"),
        ) && !uterms.insert(u.unit_term_id.as_str())
        {
            fail!(
                d,
                DUPLICATE_UNIT_TERM,
                format!("{p}.unitTermId"),
                "ontology unit term `{}` is bound by more than one pack-local unit",
                u.unit_term_id
            );
        }
        if d.exact(
            &u.quantity_kind_term_id,
            b"*",
            c::EMPTY_QUANTITY_KIND_TERM,
            c::INVALID_QUANTITY_KIND_TERM,
            "quantityKindTermId",
            term_bad,
            &format!("{p}.quantityKindTermId"),
        ) {
            qterms.insert(u.quantity_kind_term_id.as_str());
        }
        if nonempty(&u.unit_term_id)
            && nonempty(&u.quantity_kind_term_id)
            && u.unit_term_id == u.quantity_kind_term_id
        {
            d.err(
                c::INCONSISTENT_DIMENSION_BINDING,
                "a unit term cannot also be its quantity-kind/dimension term",
                format!("{p}.quantityKindTermId"),
            );
        }
        if u.precision > MAX_LEDGER_SCALE {
            fail!(
                d,
                UNIT_SCALE_OUT_OF_RANGE,
                format!("{p}.precision"),
                "unit precision {} exceeds maximum {MAX_LEDGER_SCALE}",
                u.precision
            );
        }
        if units.insert(u.unit_id.as_str(), u).is_some() {
            fail!(
                d,
                DUPLICATE_UNIT,
                format!("{p}.unitId"),
                "duplicate unit id `{}`",
                u.unit_id
            );
        }
    }
    for (i, u) in pack.units.iter().enumerate() {
        if d.truncated {
            break;
        }
        if has_str(&uterms, &u.quantity_kind_term_id) || has_str(&qterms, &u.unit_term_id) {
            d.err(
                c::INCONSISTENT_DIMENSION_BINDING,
                "unit-term and quantity-kind/dimension term roles must be disjoint within a pack",
                format!("units[{i}].unitTermId"),
            );
        }
    }
    units
}

fn validate_parameters(
    tpl: &LedgerTemplateIr,
    tp: &str,
    d: &mut LedgerDiagnostics,
) -> BTreeMap<String, ParameterModel> {
    let mut params = BTreeMap::new();
    for (i, p) in tpl.parameters.iter().enumerate() {
        if d.truncated {
            break;
        }
        let path = format!("{tp}.parameters[{i}]");
        d.id(&p.parameter_id, format!("{path}.parameterId"));
        if params.contains_key(&p.parameter_id) {
            fail!(
                d,
                DUPLICATE_PARAMETER,
                format!("{path}.parameterId"),
                "duplicate parameter id `{}`",
                p.parameter_id
            );
            continue;
        }
        if p.scale > MAX_LEDGER_SCALE {
            fail!(
                d,
                PARAMETER_SCALE_OUT_OF_RANGE,
                format!("{path}.scale"),
                "parameter scale {} exceeds maximum {MAX_LEDGER_SCALE}",
                p.scale
            );
            continue;
        }
        let (Some(min_u), Some(max_u)) = (
            d.parse_i128(&p.min_unscaled, format!("{path}.minUnscaled")),
            d.parse_i128(&p.max_unscaled, format!("{path}.maxUnscaled")),
        ) else {
            continue;
        };
        if min_u > max_u {
            d.err(
                c::INVALID_BOUNDS,
                "minUnscaled must be less than or equal to maxUnscaled",
                path,
            );
            continue;
        }
        params.insert(
            p.parameter_id.clone(),
            ParameterModel {
                scale: p.scale,
                min_unscaled: min_u,
                max_unscaled: max_u,
            },
        );
    }
    params
}

pub(super) fn has_str(set: &BTreeSet<&str>, key: &str) -> bool {
    set.contains(key)
}

fn exact_identity(value: &str, forbidden: &[u8]) -> bool {
    nonempty(value)
        && !value
            .bytes()
            .any(|b| b.is_ascii_whitespace() || forbidden.contains(&b))
}

fn is_canonical_sha256(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn nonempty(value: &str) -> bool {
    !value.is_empty() && value.trim() == value
}

fn diag(
    code: &str,
    message: impl Into<String>,
    path: impl Into<String>,
    artifact_id: Option<String>,
) -> Diagnostic {
    Diagnostic {
        code: code.to_string(),
        severity: DiagnosticSeverity::Error,
        message: message.into(),
        artifact_id,
        path: Some(path.into()),
        remediation: Some(DiagnosticRemediation::FixDefinition),
    }
}

#[cfg(test)]
mod tests {
    use norn_ir::quantity_ledger::{canonical_parts, checked_pow10};
    use norn_testkit::hegel::generators as gs;

    #[test]
    fn canonical_decimal_is_exact_and_idempotent() {
        crate::hegel(256, |tc| {
            let (unscaled, scale) = (
                tc.draw(gs::integers::<i128>()),
                tc.draw(gs::integers::<u8>()),
            );
            let (coefficient, normalized_scale) = canonical_parts(unscaled, scale);
            assert!(normalized_scale <= scale);
            let parts = (coefficient, normalized_scale);
            assert_eq!(canonical_parts(coefficient, normalized_scale), parts);
            if unscaled != 0 {
                let gap = scale.checked_sub(normalized_scale).expect("scale grew");
                let factor = checked_pow10(gap);
                let rescaled = factor.and_then(|factor| coefficient.checked_mul(factor));
                assert_eq!(rescaled, Some(unscaled));
                assert!(normalized_scale == 0 || coefficient % 10 != 0);
            } else {
                assert_eq!((coefficient, normalized_scale), (0, 0));
            }
        });
    }
}
