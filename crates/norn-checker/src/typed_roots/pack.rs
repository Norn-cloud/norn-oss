//! Validate a business pack using its typed discriminator.
use super::{BTreeMap, Diagnostic, JsonValue, invalid_diagnostic};

pub(super) fn check_business_pack_root(
    object: &BTreeMap<String, JsonValue>,
    diagnostics: &mut Vec<Diagnostic>,
    artifact_id: Option<&str>,
) {
    if matches!(object.get("packKind"), Some(JsonValue::String(kind)) if kind == "ontology") {
        check_root!(
            norn_ir::OntologyPackRoot,
            "ontology_pack.validation.invalid_payload",
            object,
            diagnostics,
            artifact_id,
            members {
                "packId" => String,
                "packVersion" => norn_ir::IrVersion01,
                "packKind" => norn_ir::OntologyPackKind,
            }
            arrays {
                "sources" => norn_ir::OntologySource,
                "terms" => norn_ir::OntologyTerm,
                "mappings" => norn_ir::OntologyMapping,
                "shapes" => norn_ir::OntologyShape,
            }
        );
    } else if matches!(object.get("packKind"), Some(JsonValue::String(kind)) if kind == "quantity_ledger")
    {
        check_root!(
            norn_ir::business_pack::QuantityLedgerRoot,
            "business_pack.validation.invalid_payload",
            object, diagnostics, artifact_id,
            members {
                "packId" => String, "packVersion" => String,
                "packKind" => norn_ir::business_pack::QuantityLedgerKind,
                "ledger" => norn_ir::quantity_ledger::LedgerPackIr, "accountLimit" => norn_ir::WholeNumber,
            }
            arrays { "unrestrictedAccounts" => String }
        );
    } else if matches!(object.get("packKind"), Some(JsonValue::String(kind)) if kind == "link") {
        check_root!(
            norn_ir::OntologyLinkRoot,
            "ontology_link.validation.invalid_payload",
            object,
            diagnostics,
            artifact_id,
            members {
                "packId" => String,
                "packVersion" => norn_ir::IrVersion01,
                "packKind" => norn_ir::OntologyLinkKind,
                "fromPack" => norn_ir::LinkedPack,
                "toPack" => norn_ir::LinkedPack,
            }
            arrays {
                "correspondences" => norn_ir::TermCorrespondence,
                "residuals" => norn_ir::LinkResidual,
            }
        );
    } else {
        check_root!(
            norn_ir::CompositionPackRoot,
            "business_pack.validation.invalid_payload",
            object,
            diagnostics,
            artifact_id,
            members {
                "packId" => String,
                "packVersion" => String,
                "packKind" => norn_ir::CompositionPackKind,
            }
            arrays {
                "provides" => String,
                "artifacts" => norn_ir::PackArtifactRef,
                "instances" => norn_ir::PackInstance,
            }
        );
    }
}
