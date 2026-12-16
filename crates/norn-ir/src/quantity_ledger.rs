#![doc = " Conserved-quantity ledger pack IR types."]
#![doc = ""]
#![doc = " The pure seal-time checker, evaluator, and posting boundary that consume"]
#![doc = " these types live in `norn_checker::quantity_ledger`."]
#![doc = ""]
#![doc = " This module is intentionally independent of CALA, Turso, CEL, and the"]
#![doc = " runtime engine. The closed authoring-expression module lowers a deliberately"]
#![doc = " small affine language into [`LinearAmountIr`]. The seal checker then"]
#![doc = " validates that exact scaled-integer representation and checks that every"]
#![doc = " template has a zero constant and zero coefficient for every `(unit, layer)`"]
#![doc = " partition. It is executable code and testable evidence, but it is not a"]
#![doc = " Lean or other proof-assistant correspondence claim."]

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::Diagnostic;

mod cell;
pub use cell::{
    QUANTITY_CELL_VERSION, QuantityBalanceVersion, QuantityOperation, QuantityRequest,
    QuantityResolution, QuantitySlice,
};

#[doc = " VAL-EXACT-1: remove only representational zeros; retain the exact value."]
#[must_use]
pub fn canonical_parts(mut unscaled: i128, mut scale: u8) -> (i128, u8) {
    if unscaled == 0 {
        return (0, 0);
    }
    while scale > 0 && unscaled.checked_rem(10) == Some(0) {
        let Some(next) = unscaled.checked_div(10) else {
            break;
        };
        unscaled = next;
        let Some(next_scale) = scale.checked_sub(1) else {
            break;
        };
        scale = next_scale;
    }
    (unscaled, scale)
}

#[doc = " VAL-EXACT-1: exact decimal alignment multiplier, or overflow refusal."]
#[must_use]
pub fn checked_pow10(exponent: u8) -> Option<i128> {
    let mut value = 1_i128;
    let mut remaining = exponent;
    while let Some(next_remaining) = remaining.checked_sub(1) {
        value = value.checked_mul(10)?;
        remaining = next_remaining;
    }
    Some(value)
}

#[doc = " Wire version of the narrow v1 quantity-ledger checker input."]
pub const LEDGER_PACK_IR_VERSION: &str = "1.2";

#[doc = " Version of the executable normalization and conservation algorithm."]
pub const LEDGER_PACK_CHECKER_VERSION: &str = "0.3.0";

#[doc = " Wire version of a conservation certificate and its hash preimage."]
pub const CONSERVATION_CERTIFICATE_VERSION: &str = "1.1";

#[doc = " Wire version of the proof-to-authority posting boundary."]
pub const QUANTITY_POSTING_CONTRACT_VERSION: &str = "1.1";

#[doc = " Highest scale admitted by the downstream decimal boundary."]
pub const MAX_LEDGER_SCALE: u8 = 28;

#[doc = " Minimal declarative input required to check quantity conservation."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LedgerPackIr {
    pub ir_version: String,
    pub pack_id: String,
    #[doc = " Exact promoted ontology artifact whose term identities this pack uses."]
    pub ontology_artifact: LedgerOntologyArtifactPin,
    pub units: Vec<LedgerUnitIr>,
    pub accounts: Vec<LedgerAccountIr>,
    pub layers: Vec<LedgerLayerIr>,
    pub templates: Vec<LedgerTemplateIr>,
}

#[doc = " Exact immutable ontology artifact identity admitted by this ledger pack."]
#[doc = ""]
#[doc = " The ledger checker does not interpret OWL, follow mappings, or infer a"]
#[doc = " conversion. An outer promotion boundary must establish that this pin names"]
#[doc = " an admitted ontology artifact; this checker only makes the pin mandatory"]
#[doc = " and binds it into every downstream digest and certificate."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LedgerOntologyArtifactPin {
    pub artifact_id: String,
    pub artifact_version: String,
    pub artifact_sha256: String,
}

#[doc = " One pack-local conserved base unit."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LedgerUnitIr {
    pub unit_id: String,
    #[doc = " Exact ontology term identifying the representation unit."]
    pub unit_term_id: String,
    #[doc = " Exact ontology term identifying the conserved quantity kind/dimension."]
    pub quantity_kind_term_id: String,
    #[doc = " Number of base-10 fractional digits in the canonical stored amount."]
    #[serde(deserialize_with = "crate::members::deserialize_u8")]
    #[schemars(with = "u8")]
    pub precision: u8,
}

#[doc = " One pack-local posting account and the open unit identifiers it admits."]
#[doc = ""]
#[doc = " Accounts do not encode monetary debit/credit assumptions. The same closed"]
#[doc = " machinery can conserve currency, mass, energy, inventory, carbon, or any"]
#[doc = " other declared unit."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LedgerAccountIr {
    pub account_id: String,
    pub allowed_unit_ids: Vec<String>,
    #[doc = " Explicit funding semantics; omitted authoring values mean gross."]
    #[serde(default)]
    pub funding: LedgerFundingPolicy,
}

#[doc = " Closed, checker-admitted funding semantics within one conserved partition."]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum LedgerFundingPolicy {
    #[doc = " Every outgoing leg must be independently funded before this vector."]
    #[default]
    Gross,
    #[doc = " Only this vector's incoming legs in the same partition may fund outgoing."]
    Net,
}

#[doc = " One closed pack-local balance layer, such as posted or pending."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LedgerLayerIr {
    pub layer_id: String,
}

#[doc = " A fixed-arity transaction template and its typed parameters."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LedgerTemplateIr {
    pub template_id: String,
    pub parameters: Vec<LedgerParameterIr>,
    pub legs: Vec<LedgerLegIr>,
}

#[doc = " Declared exact input range. Bounds are canonical signed decimal strings"]
#[doc = " containing the unscaled integer at `scale`."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LedgerParameterIr {
    pub parameter_id: String,
    #[serde(deserialize_with = "crate::members::deserialize_u8")]
    #[schemars(with = "u8")]
    pub scale: u8,
    pub min_unscaled: String,
    pub max_unscaled: String,
}

#[doc = " One signed leg. Positive and negative coefficients encode the two sides of"]
#[doc = " a conservation equation; no implicit debit/credit sign is introduced."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LedgerLegIr {
    pub leg_id: String,
    pub account_id: String,
    pub unit_id: String,
    pub layer: String,
    pub amount: LinearAmountIr,
}

#[doc = " A normalized-source linear expression before scale alignment."]
#[doc = ""]
#[doc = " Its real value is `constant + sum(coefficient_i * parameter_i)`. Each"]
#[doc = " integer field is encoded as a canonical decimal string and interpreted at"]
#[doc = " its adjacent scale. Only exact power-of-ten upscaling is admitted in v1;"]
#[doc = " division and rounding never occur."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinearAmountIr {
    #[serde(deserialize_with = "crate::members::deserialize_u8")]
    #[schemars(with = "u8")]
    pub result_scale: u8,
    pub constant_unscaled: String,
    #[serde(deserialize_with = "crate::members::deserialize_u8")]
    #[schemars(with = "u8")]
    pub constant_scale: u8,
    pub terms: Vec<LinearTermIr>,
}

#[doc = " One exact linear coefficient applied to a declared template parameter."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LinearTermIr {
    pub parameter_id: String,
    pub coefficient_unscaled: String,
    #[serde(deserialize_with = "crate::members::deserialize_u8")]
    #[schemars(with = "u8")]
    pub coefficient_scale: u8,
}

#[doc = " Auditable zero-residual evidence produced for one template partition."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConservationCertificate {
    pub certificate_version: String,
    pub certificate_sha256: String,
    pub ir_version: String,
    pub checker_version: String,
    pub pack_id: String,
    pub pack_sha256: String,
    pub ontology_artifact: LedgerOntologyArtifactPin,
    pub template_id: String,
    pub unit_id: String,
    pub unit_term_id: String,
    pub quantity_kind_term_id: String,
    pub layer: String,
    pub unit_precision: u8,
    pub constant_residual_unscaled: String,
    pub parameter_residuals_unscaled: BTreeMap<String, String>,
}

#[doc = " Complete deterministic checker result. Certificates are emitted only when"]
#[doc = " the entire pack validates; partial certificates cannot activate a pack."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LedgerPackValidation {
    pub ok: bool,
    pub diagnostics: Vec<Diagnostic>,
    pub certificates: Vec<ConservationCertificate>,
}

#[doc = " A runtime parameter at an explicit exact scale."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LedgerParameterValue {
    pub parameter_id: String,
    pub scale: u8,
    pub unscaled: String,
}

#[doc = " Exact evaluated leg amount at the unit's canonical precision."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EvaluatedLedgerLeg {
    pub leg_id: String,
    pub account_id: String,
    pub unit_id: String,
    pub layer: String,
    pub unit_precision: u8,
    pub amount_unscaled: String,
}

#[doc = " Runtime evaluation output after bounds, scale, arithmetic, and conservation"]
#[doc = " checks have all succeeded."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LedgerTemplateEvaluation {
    pub pack_id: String,
    pub template_id: String,
    pub legs: Vec<EvaluatedLedgerLeg>,
}
