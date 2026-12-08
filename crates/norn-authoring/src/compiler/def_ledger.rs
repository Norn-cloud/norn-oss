//! Lower declarative quantity ledgers without evaluating authoring code.
use norn_ir::business_pack::{QuantityLedgerKind, QuantityLedgerRoot};
use norn_ir::quantity_ledger::{
    LEDGER_AMOUNT_EXPRESSION_VERSION, LEDGER_PACK_IR_VERSION, LedgerAmountExpressionIr,
    LedgerAmountExpressionNode, LedgerLegIr, LedgerOntologyArtifactPin, LedgerPackIr,
    LedgerParameterIr, LedgerTemplateIr, LedgerUnitIr, lower_ledger_amount_expression,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use tsrs_ast::{Kind, Node};
use tsrs_checker::Checker;
use tsrs_core::P;

use super::def_helpers::{DefinitionCompiler, LoweredDef};
use super::types::{CompileError, EnvelopeMeta, EnvelopeOptions, build_envelope_checked};
use super::value_schema::ExpansionBudget;

/// Receipt digest of the active `registry/packs/quantity-units` 1.0.0 envelope.
const QUANTITY_UNITS_VERSION: &str = "1.0.0";
const QUANTITY_UNITS_SHA256: &str =
    "6761796d0fdcc33a5ba28169866cb69d5554013565e7b74231612c29c22b7b29";
/// Receipt digest of the legacy v0 `quantity-units` 0.1.0 envelope.
const QUANTITY_UNITS_V0_SHA256: &str =
    "48964af0723b9f01a72429a6f910618a9aec071d8c8f52c99c531ec775948a94";

fn default_quantity_units_pin() -> LedgerOntologyArtifactPin {
    LedgerOntologyArtifactPin {
        artifact_id: "norn.ontology-pack.quantity-units".to_owned(),
        artifact_version: QUANTITY_UNITS_VERSION.to_owned(),
        artifact_sha256: QUANTITY_UNITS_SHA256.to_owned(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TemplateLeg {
    leg_id: String,
    account_id: String,
    unit_id: String,
    layer: String,
    amount: LedgerAmountExpressionNode,
}

impl DefinitionCompiler<'_> {
    fn ledger_literal<T: DeserializeOwned>(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        node: P<Node>,
    ) -> Result<T, CompileError> {
        serde_json::from_value(self.json(checker, expansion, node, 0)?)
            .map_err(|error| CompileError::new("NORN-FLOW-LITERAL", error.to_string(), node))
    }

    fn ledger_template(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        template_id: &str,
        node: P<Node>,
        units: &std::collections::BTreeMap<&str, u8>,
    ) -> Result<LedgerTemplateIr, CompileError> {
        let call = self.deref(checker, node)?;
        if call.kind() != Kind::CallExpression
            || self.call_id(checker, call).as_deref() != Some("@norn/authoring#Norn.template")
        {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                "expected Norn.template({ params, legs })",
                node,
            ));
        }
        let m = self.meta(checker, call, &["params", "legs"])?;
        let parameters: Vec<LedgerParameterIr> =
            self.ledger_literal(checker, expansion, Self::member(&m, "params", call)?)?;
        let mut legs = Vec::new();
        for entry in self.list(checker, Self::member(&m, "legs", call)?)? {
            let leg: TemplateLeg = self.ledger_literal(checker, expansion, entry)?;
            let precision = units.get(leg.unit_id.as_str()).ok_or_else(|| {
                CompileError::new(
                    "NORN-FLOW-LITERAL",
                    format!("unknown ledger unit {}", leg.unit_id),
                    entry,
                )
            })?;
            let amount = lower_ledger_amount_expression(
                &LedgerAmountExpressionIr {
                    expression_version: LEDGER_AMOUNT_EXPRESSION_VERSION.to_owned(),
                    result_scale: *precision,
                    expression: leg.amount,
                },
                &parameters,
            )
            .map_err(|error| CompileError::new("NORN-FLOW-LITERAL", error.message, entry))?;
            legs.push(LedgerLegIr {
                leg_id: leg.leg_id,
                account_id: leg.account_id,
                unit_id: leg.unit_id,
                layer: leg.layer,
                amount,
            });
        }
        Ok(LedgerTemplateIr {
            template_id: template_id.to_owned(),
            parameters,
            legs,
        })
    }

    pub(super) fn compile_ledger(
        &mut self,
        checker: &mut Checker,
        expansion: &mut ExpansionBudget,
        call: P<Node>,
        options: &EnvelopeOptions,
    ) -> Result<LoweredDef, CompileError> {
        let [name, spec] = call.as_call_expression().arguments().nodes() else {
            return Err(CompileError::new(
                "NORN-FLOW-LITERAL",
                "Norn.ledger takes an id and declaration",
                call,
            ));
        };
        let id = self.string(checker, *name)?;
        let keys = &[
            "version",
            "units",
            "ontologyArtifact",
            "layers",
            "templates",
            "accounts",
            "accountLimit",
            "unrestrictedAccounts",
        ];
        let required = &[
            "version",
            "units",
            "layers",
            "templates",
            "accounts",
            "accountLimit",
            "unrestrictedAccounts",
        ];
        let m = self.closed_record(checker, *spec, keys, required)?;
        let field = |key| Self::member(&m, key, call);
        let units: Vec<LedgerUnitIr> = self.ledger_literal(checker, expansion, field("units")?)?;
        let precisions = units
            .iter()
            .map(|u| (u.unit_id.as_str(), u.precision))
            .collect();
        let mut templates = Vec::new();
        for (key, node) in self.record(checker, field("templates")?)?.iter() {
            templates.push(self.ledger_template(checker, expansion, key, node, &precisions)?);
        }
        let ontology_artifact = if let Some(ontology_node) = m.get("ontologyArtifact") {
            let ontology = self.json(checker, expansion, ontology_node, 0)?;
            match ontology {
                serde_json::Value::String(shorthand) if shorthand == "quantity-units" => {
                    default_quantity_units_pin()
                }
                serde_json::Value::String(shorthand) if shorthand == "quantity-units@0.1.0" => {
                    LedgerOntologyArtifactPin {
                        artifact_id: "norn.ontology-pack.quantity-units".to_owned(),
                        artifact_version: "0.1.0".to_owned(),
                        artifact_sha256: QUANTITY_UNITS_V0_SHA256.to_owned(),
                    }
                }
                serde_json::Value::String(shorthand) => {
                    return Err(CompileError::new(
                        "NORN-FLOW-LITERAL",
                        format!(
                            "unknown ontologyArtifact shorthand {shorthand:?}; expected \"quantity-units\", \"quantity-units@0.1.0\", or {{ artifactId, artifactVersion, artifactSha256 }}"
                        ),
                        ontology_node,
                    ));
                }
                other @ (serde_json::Value::Null
                | serde_json::Value::Bool(_)
                | serde_json::Value::Number(_)
                | serde_json::Value::Array(_)
                | serde_json::Value::Object(_)) => {
                    serde_json::from_value(other).map_err(|error| {
                        CompileError::new("NORN-FLOW-LITERAL", error.to_string(), ontology_node)
                    })?
                }
            }
        } else {
            default_quantity_units_pin()
        };
        let ledger = LedgerPackIr {
            ir_version: LEDGER_PACK_IR_VERSION.to_owned(),
            pack_id: id.clone(),
            ontology_artifact,
            units,
            templates,
            layers: self.ledger_literal(checker, expansion, field("layers")?)?,
            accounts: self.ledger_literal(checker, expansion, field("accounts")?)?,
        };
        let meta = EnvelopeMeta {
            kind: "business_pack".to_owned(),
            artifact_id: id.clone(),
            namespace: id.split('.').next().unwrap_or_default().to_owned(),
            name: id.clone(),
            version: self.string(checker, field("version")?)?,
            dependencies: vec![
                serde_json::json!({"artifactId":ledger.ontology_artifact.artifact_id,"version":ledger.ontology_artifact.artifact_version,"kind":"business_pack","required":true}),
            ],
        };
        let root = QuantityLedgerRoot {
            pack_id: id,
            pack_version: meta.version.clone(),
            pack_kind: QuantityLedgerKind::QuantityLedger,
            ledger,
            account_limit: self.ledger_literal(checker, expansion, field("accountLimit")?)?,
            unrestricted_accounts: self.strings(checker, field("unrestrictedAccounts")?)?,
        };
        let payload = serde_json::to_value(root)
            .map_err(|error| CompileError::new("NORN-FLOW-LITERAL", error.to_string(), call))?;
        let artifact = build_envelope_checked(meta, payload, options, call)?;
        Self::assert_expansion(expansion, &artifact, call)?;
        Ok(LoweredDef {
            artifact,
            labels: None,
            at: Some(self.at(call)),
        })
    }
}
