#![doc = " OSI 0.1.1 and Apache Ossie 0.2.0 interchange ABI helpers shared by native"]
#![doc = " CLI commands and WebAssembly hosts."]

use std::collections::{BTreeMap, BTreeSet};

use norn_checker::entity_instance::{EffectiveCatalog, EffectiveKind};
use norn_checker::entity_scopes::ScopedView;
use norn_checker::{
    Diagnostic, EntityArtifactSetContext, OntologyBinding, TenantLayer, diagnostics_to_json,
    export_osi, export_ossie_v020, generate_metric_ir, import_osi,
};
use norn_ir::metric::{DimensionPath, MetricAdditivity, MetricNorn};
use norn_ir::osi::{Dataset, Field, parse_osi_json};
use norn_ir::{
    ArtifactEnvelope, DiagnosticSeverity, IrVersion01, LinkId, MetricDefinition, Multiplicity,
    ObjectTypeName, PropertyId, PropertyType, PropertyTypeName, ScopeRef,
};
mod matcher;

use matcher::{
    CanonicalPropertySpec, CanonicalTypeSpec, OntologyMatchProposal, ProposalStatus,
    SourceColumnProfile, SourceTableProfile, match_tables_to_ontology,
};
use norn_ui_checker::check_artifact_set;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::checker::{AbiError, TenantInput, envelopes_or_invalid, parse_array};

#[doc = " Format tag of [`export_osi_json`] output."]
pub const OSI_EXPORT_FORMAT: &str = "norn-checker-abi/osi-export@1";
#[doc = " Format tag of [`import_osi_json`] output."]
pub const OSI_IMPORT_FORMAT: &str = "norn-checker-abi/osi-import@1";
#[doc = " Format tag of [`scaffold_osi_json`] output."]
pub const OSI_SCAFFOLD_FORMAT: &str = "norn-checker-abi/osi-scaffold@1";

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OsiContextInput {
    #[serde(default)]
    base: Vec<Value>,
    #[serde(default)]
    registry: BTreeSet<PropertyTypeName>,
    #[serde(default)]
    tenant: Option<TenantInput>,
    #[serde(default)]
    limits: Option<norn_ir::ResourceLimitProfile>,
}

fn invalid(argument: &'static str, detail: impl Into<String>) -> AbiError {
    AbiError::InvalidInput {
        argument,
        detail: detail.into(),
    }
}

fn parse_context(text: &str) -> Result<OsiContextInput, AbiError> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| invalid("context", error.to_string()))?;
    match value {
        Value::Null => Ok(OsiContextInput::default()),
        other @ (Value::Bool(_)
        | Value::Number(_)
        | Value::String(_)
        | Value::Array(_)
        | Value::Object(_)) => {
            serde_json::from_value(other).map_err(|error| invalid("context", error.to_string()))
        }
    }
}

fn has_errors(diagnostics: &[Diagnostic]) -> bool {
    diagnostics
        .iter()
        .any(|diagnostic| diagnostic.severity == DiagnosticSeverity::Error)
}

fn shared_candidate_scope(artifacts: &[ArtifactEnvelope]) -> ScopeRef {
    let Some(first) = artifacts.first() else {
        return ScopeRef::default();
    };
    if artifacts
        .iter()
        .all(|artifact| artifact.scope == first.scope)
    {
        first.scope.clone()
    } else {
        ScopeRef::default()
    }
}

fn build_catalog(
    artifacts_json: &str,
    context_json: &str,
) -> Result<Result<EffectiveCatalog, Vec<Diagnostic>>, AbiError> {
    let raw_artifacts = parse_array("artifacts", artifacts_json)?;
    let artifacts = envelopes_or_invalid("artifacts", &raw_artifacts)?;
    let context = parse_context(context_json)?;
    drop(context.limits);
    let base = envelopes_or_invalid("context.base", &context.base)?;
    let tenant = context.tenant.as_ref().map(|tenant| TenantLayer {
        tenant_id: &tenant.tenant_id,
        namespace: &tenant.namespace,
    });
    let mut registry = context.registry;
    registry.insert(PropertyTypeName("iso4217.currency_code".into()));
    let findings = check_artifact_set(
        &artifacts,
        &EntityArtifactSetContext {
            registry: &registry,
            base: &base,
            tenant,
        },
    );
    if has_errors(&findings) {
        return Ok(Err(findings));
    }
    let scope = shared_candidate_scope(&artifacts);
    Ok(Ok(
        ScopedView::bound(&scope, &artifacts, &base, &registry).into_catalog()
    ))
}

fn decode_metrics(metrics_json: Option<&str>) -> Result<Vec<MetricDefinition>, AbiError> {
    let Some(raw) = metrics_json else {
        return Ok(Vec::new());
    };
    let value: Value =
        serde_json::from_str(raw).map_err(|error| invalid("metrics", error.to_string()))?;
    match value {
        Value::Array(_) => {
            serde_json::from_value(value).map_err(|error| invalid("metrics", error.to_string()))
        }
        Value::Object(_) => {
            let one: MetricDefinition = serde_json::from_value(value)
                .map_err(|error| invalid("metrics", error.to_string()))?;
            Ok(vec![one])
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => Err(invalid(
            "metrics",
            "expected a MetricDefinition object or JSON array of MetricDefinitions",
        )),
    }
}

#[doc = " Check an ontology artifact set and export an OSI 0.1.1 or Apache Ossie 0.2.0"]
#[doc = " JSON document with `x-norn` members stripped cleanly."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns [`AbiError`] when any input JSON is malformed."]
pub fn export_osi_json(
    artifacts_json: &str,
    context_json: &str,
    model_name: &str,
    metrics_json: Option<&str>,
    ossie_v020: bool,
) -> Result<String, AbiError> {
    if model_name.trim().is_empty() {
        return Err(invalid("modelName", "model name must not be empty"));
    }
    let catalog = match build_catalog(artifacts_json, context_json)? {
        Ok(catalog) => catalog,
        Err(findings) => {
            return Ok(crate::abi_json(json!({
                "format": OSI_EXPORT_FORMAT,
                "ok": false,
                "document": null,
                "metricIr": null,
                "diagnostics": diagnostics_to_json(&findings),
            })));
        }
    };
    let definitions = decode_metrics(metrics_json)?;
    let metric_ir = match generate_metric_ir(model_name, &definitions, &catalog) {
        Ok(ir) => ir,
        Err(findings) => {
            return Ok(crate::abi_json(json!({
                "format": OSI_EXPORT_FORMAT,
                "ok": false,
                "document": null,
                "metricIr": null,
                "diagnostics": diagnostics_to_json(&findings),
            })));
        }
    };
    let exported = if ossie_v020 {
        match export_ossie_v020(&metric_ir) {
            Ok(doc) => doc,
            Err(findings) => {
                return Ok(crate::abi_json(json!({
                    "format": OSI_EXPORT_FORMAT,
                    "ok": false,
                    "document": null,
                    "metricIr": null,
                    "diagnostics": diagnostics_to_json(&findings),
                })));
            }
        }
    } else {
        export_osi(&metric_ir).map_err(|error| invalid("export", error.to_string()))?
    };
    let spec = if ossie_v020 {
        "ossie-0.2.0"
    } else {
        "osi-0.1.1"
    };
    Ok(crate::abi_json(json!({
        "format": OSI_EXPORT_FORMAT,
        "ok": true,
        "spec": spec,
        "document": exported,
        "metricIr": metric_ir,
        "diagnostics": diagnostics_to_json(&[]),
    })))
}

#[doc = " Parse an external OSI 0.1.1 or Apache Ossie 0.2.0 JSON document together"]
#[doc = " with an explicit [`OntologyBinding`] JSON and validate it fail-closed"]
#[doc = " against the checked Norn ontology."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns [`AbiError`] when any JSON input is structurally malformed."]
pub fn import_osi_json(
    artifacts_json: &str,
    context_json: &str,
    osi_document_json: &str,
    binding_json: &str,
) -> Result<String, AbiError> {
    let document = parse_osi_json(osi_document_json)
        .map_err(|error| invalid("osiDocument", error.to_string()))?;
    let binding: OntologyBinding = serde_json::from_str(binding_json)
        .map_err(|error| invalid("binding", error.to_string()))?;
    let catalog = match build_catalog(artifacts_json, context_json)? {
        Ok(catalog) => catalog,
        Err(findings) => {
            return Ok(crate::abi_json(json!({
                "format": OSI_IMPORT_FORMAT,
                "ok": false,
                "metricIr": null,
                "diagnostics": diagnostics_to_json(&findings),
            })));
        }
    };
    match import_osi(&document, &binding, &catalog) {
        Ok(metric_ir) => Ok(crate::abi_json(json!({
            "format": OSI_IMPORT_FORMAT,
            "ok": true,
            "metricIr": metric_ir,
            "diagnostics": diagnostics_to_json(&[]),
        }))),
        Err(findings) => Ok(crate::abi_json(json!({
            "format": OSI_IMPORT_FORMAT,
            "ok": false,
            "metricIr": null,
            "diagnostics": diagnostics_to_json(&findings),
        }))),
    }
}

fn snake_id(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_lower = false;
    let mut sep = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            if !out.is_empty() && (sep || (prev_lower && ch.is_ascii_uppercase())) {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
            sep = false;
            prev_lower = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        } else {
            sep = true;
            prev_lower = false;
        }
    }
    if out.is_empty() {
        "field".to_owned()
    } else if !out.starts_with(|c: char| c.is_ascii_lowercase()) {
        format!("f_{out}")
    } else {
        out
    }
}

fn pascal_id(raw: &str) -> String {
    let mut out = String::new();
    for part in snake_id(raw).split('_') {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.push(first.to_ascii_uppercase());
            out.extend(chars);
        }
    }
    if !out.starts_with(|c: char| c.is_ascii_uppercase()) {
        out.insert_str(0, "Entity");
    }
    out
}

fn infer_field_scalar_and_tags(field: &Field) -> (String, Vec<String>) {
    let name = snake_id(&field.name);
    let tokens: BTreeSet<&str> = name.split('_').collect();
    let mut tags = Vec::new();
    if field.dimension.as_ref().is_some_and(|d| d.is_time)
        || tokens
            .iter()
            .any(|t| matches!(*t, "date" | "day" | "time" | "timestamp" | "at" | "on"))
    {
        tags.push("date".to_owned());
        let scalar = if tokens.contains("date") || name.ends_with("_on") {
            "date"
        } else {
            "timestamp"
        };
        return (scalar.to_owned(), tags);
    }
    if tokens.iter().any(|t| matches!(*t, "email" | "mail")) {
        tags.push("email".to_owned());
        return ("string".to_owned(), tags);
    }
    if tokens
        .iter()
        .any(|t| matches!(*t, "phone" | "mobile" | "tel" | "telephone"))
    {
        tags.push("phone".to_owned());
        return ("string".to_owned(), tags);
    }
    if tokens.iter().any(|t| matches!(*t, "currency" | "ccy")) {
        tags.push("currency".to_owned());
        return ("string".to_owned(), tags);
    }
    if tokens.iter().any(|t| {
        matches!(
            *t,
            "amount" | "total" | "price" | "money" | "balance" | "debit" | "credit" | "cost"
        )
    }) {
        tags.push("money".to_owned());
        return ("decimal".to_owned(), tags);
    }
    if tokens
        .iter()
        .any(|t| matches!(*t, "qty" | "quantity" | "count" | "idx"))
    {
        return ("integer".to_owned(), tags);
    }
    if tokens
        .iter()
        .any(|t| matches!(*t, "status" | "state" | "stage"))
    {
        tags.push("status".to_owned());
        return ("string".to_owned(), tags);
    }
    ("string".to_owned(), tags)
}

fn effective_kind_scalar(kind: &EffectiveKind) -> String {
    match kind {
        EffectiveKind::Base(ty) => match ty {
            PropertyType::Integer { .. } => "integer".to_owned(),
            PropertyType::Decimal { .. } | PropertyType::DecimalBinding { .. } => {
                "decimal".to_owned()
            }
            PropertyType::Boolean {} => "boolean".to_owned(),
            PropertyType::Date {} => "date".to_owned(),
            PropertyType::Timestamp { .. } => "timestamp".to_owned(),
            PropertyType::Text { .. }
            | PropertyType::Enum { .. }
            | PropertyType::Duration {}
            | PropertyType::Record { .. }
            | PropertyType::JsonExt { .. }
            | PropertyType::Ref { .. } => "string".to_owned(),
        },
        EffectiveKind::Registry(_) | EffectiveKind::Unresolved => "string".to_owned(),
    }
}

fn dataset_to_table_profile(dataset: &Dataset) -> SourceTableProfile {
    let mut seen = BTreeSet::new();
    let mut columns = Vec::new();
    for field in &dataset.fields {
        seen.insert(field.name.clone());
        let (scalar, semantic_tags) = infer_field_scalar_and_tags(field);
        columns.push(SourceColumnProfile {
            name: field.name.clone(),
            scalar,
            semantic_tags,
        });
    }
    for key in &dataset.primary_key {
        if seen.insert(key.clone()) {
            columns.push(SourceColumnProfile {
                name: key.clone(),
                scalar: "string".to_owned(),
                semantic_tags: Vec::new(),
            });
        }
    }
    SourceTableProfile {
        name: dataset.name.clone(),
        columns,
    }
}

fn catalog_to_canonical_specs(catalog: &EffectiveCatalog) -> Vec<CanonicalTypeSpec> {
    let mut specs = Vec::new();
    for name in catalog.object_type_names() {
        let Some(Ok(object)) = catalog.object_type_named(name) else {
            continue;
        };
        let full = object.name.as_str();
        let short_name = full.rsplit('.').next().unwrap_or(full).to_owned();
        let properties = object
            .properties
            .iter()
            .map(|prop| CanonicalPropertySpec {
                name: prop.id.0.clone(),
                scalar: effective_kind_scalar(&prop.kind),
                required: !prop.nullable,
                aliases: Vec::new(),
            })
            .collect();
        specs.push(CanonicalTypeSpec {
            id: object.name.0.clone(),
            name: short_name,
            properties,
        });
    }
    specs
}

fn match_proposal_json(proposal: &OntologyMatchProposal) -> Value {
    json!({
        "sourceTable": proposal.source_table,
        "targetType": proposal.target_type,
        "score": proposal.score,
        "confidence": proposal.confidence.as_str(),
        "requiredCoverage": proposal.required_coverage,
        "columnMappings": proposal.column_mappings.iter().map(|col| json!({
            "sourceColumn": col.source_column,
            "targetProperty": col.target_property,
            "score": col.score,
            "reason": col.reason,
        })).collect::<Vec<_>>(),
        "unmatchedSourceColumns": proposal.unmatched_source_columns,
        "missingRequiredProperties": proposal.missing_required_properties,
        "status": proposal.status.as_str(),
    })
}

fn draft_metric_policy(time_dimension: Option<DimensionPath>) -> MetricNorn {
    MetricNorn {
        ir_version: IrVersion01::V0_1,
        additivity: MetricAdditivity::NonAdditive,
        time_dimension,
        default_filters: Vec::new(),
        currency: None,
        safe_aggregation: None,
        owner: "TODO_SET_OWNER".to_owned(),
        certified: false,
        authz: None,
        freshness: None,
        derived: None,
        incremental: None,
    }
}

#[doc = " Scaffold a `suggested_not_admitted` [`OntologyBinding`] from"]
#[doc = " an external OSI 0.1.1 or Apache Ossie 0.2.0 JSON document, optionally"]
#[doc = " matching datasets against an admitted target ontology."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " Returns [`AbiError`] when the input document, namespace, or ontology JSON is malformed."]
#[allow(
    clippy::too_many_lines,
    reason = "single deterministic scaffold pass assembling brownfield matches, bindings and governance placeholders"
)]
pub fn scaffold_osi_json(
    osi_document_json: &str,
    namespace: &str,
    artifacts_json: Option<&str>,
    context_json: Option<&str>,
    min_score: f64,
) -> Result<String, AbiError> {
    let document = parse_osi_json(osi_document_json)
        .map_err(|error| invalid("osiDocument", error.to_string()))?;
    let [model] = document.semantic_model.as_slice() else {
        return Err(invalid(
            "osiDocument",
            "scaffold requires exactly one semantic model",
        ));
    };
    if namespace.trim().is_empty()
        || !namespace.split('.').all(|seg| {
            seg.starts_with(|c: char| c.is_ascii_lowercase())
                && seg
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        })
    {
        return Err(invalid(
            "namespace",
            "namespace must contain dot-separated lowercase identifier segments",
        ));
    }

    let catalog = if artifacts_json.is_some() || context_json.is_some() {
        match build_catalog(artifacts_json.unwrap_or("[]"), context_json.unwrap_or("{}"))? {
            Ok(catalog) => Some(catalog),
            Err(findings) => {
                return Ok(crate::abi_json(json!({
                    "format": OSI_SCAFFOLD_FORMAT,
                    "ok": false,
                    "status": ProposalStatus::SuggestedNotAdmitted.as_str(),
                    "diagnostics": diagnostics_to_json(&findings),
                })));
            }
        }
    } else {
        None
    };

    let mut binding = OntologyBinding::default();
    let mut warnings = vec![
        "All scaffolded bindings and policies are SuggestedNotAdmitted proposals. Review every dataset, field, link, owner, and additivity setting before running `norn osi import`.".to_owned(),
    ];
    let mut placeholders: Vec<Value> = Vec::new();
    let mut matches: Vec<OntologyMatchProposal> = Vec::new();

    if let Some(cat) = &catalog {
        let tables: Vec<SourceTableProfile> = model
            .datasets
            .iter()
            .map(dataset_to_table_profile)
            .collect();
        let targets = catalog_to_canonical_specs(cat);
        matches = match_tables_to_ontology(&tables, &targets, min_score);
        let mut best_by_table: BTreeMap<&str, &OntologyMatchProposal> = BTreeMap::new();
        for proposal in &matches {
            best_by_table
                .entry(proposal.source_table.as_str())
                .or_insert(proposal);
        }
        for dataset in &model.datasets {
            if let Some(best) = best_by_table.get(dataset.name.as_str()) {
                binding.datasets.insert(
                    dataset.name.clone(),
                    ObjectTypeName(best.target_type.clone()),
                );
                for col in &best.column_mappings {
                    binding.fields.insert(
                        format!("{}.{}", dataset.name, col.source_column),
                        DimensionPath {
                            links: Vec::new(),
                            property: PropertyId(col.target_property.clone()),
                        },
                    );
                }
            } else {
                let lifted = format!("{namespace}.{}", pascal_id(&dataset.name));
                binding
                    .datasets
                    .insert(dataset.name.clone(), ObjectTypeName(lifted.clone()));
                warnings.push(format!(
                    "Dataset `{}` had no ontology match >= {min_score:.2}; lifted to draft type `{lifted}`.",
                    dataset.name
                ));
                for field in &dataset.fields {
                    binding.fields.insert(
                        format!("{}.{}", dataset.name, field.name),
                        DimensionPath {
                            links: Vec::new(),
                            property: PropertyId(snake_id(&field.name)),
                        },
                    );
                }
            }
        }
        for rel in &model.relationships {
            if let (Some(from_type), Some(to_type)) = (
                binding.datasets.get(&rel.from),
                binding.datasets.get(&rel.to),
            ) {
                let candidates: Vec<&LinkId> = cat
                    .links_for_object_type(from_type.as_str())
                    .into_iter()
                    .flatten()
                    .filter(|link| {
                        link.cardinality.to == Multiplicity::One
                            && (link.target.as_str() == to_type.as_str()
                                || cat
                                    .target_types(link.target.as_str())
                                    .is_some_and(|targets| targets.contains(to_type.as_str())))
                    })
                    .map(|link| &link.id)
                    .collect();
                if let [only] = candidates.as_slice() {
                    binding.links.insert(rel.name.clone(), (*only).clone());
                } else {
                    let placeholder = snake_id(&rel.name);
                    binding
                        .links
                        .insert(rel.name.clone(), LinkId(placeholder.clone()));
                    placeholders.push(json!({
                        "kind": "relationship_link",
                        "relationship": rel.name,
                        "from": rel.from,
                        "to": rel.to,
                        "placeholder": placeholder,
                        "reason": "No unique to-one ontology link matched; confirm or author the forward link id.",
                    }));
                }
            }
        }
    } else {
        for dataset in &model.datasets {
            let lifted = format!("{namespace}.{}", pascal_id(&dataset.name));
            binding
                .datasets
                .insert(dataset.name.clone(), ObjectTypeName(lifted));
            for field in &dataset.fields {
                binding.fields.insert(
                    format!("{}.{}", dataset.name, field.name),
                    DimensionPath {
                        links: Vec::new(),
                        property: PropertyId(snake_id(&field.name)),
                    },
                );
            }
        }
        for rel in &model.relationships {
            let base = rel
                .from_columns
                .first()
                .map_or_else(|| snake_id(&rel.name), |col| snake_id(col));
            let base = base.strip_suffix("_id").unwrap_or(&base);
            let role = if base.is_empty() {
                snake_id(&rel.name)
            } else {
                base.to_owned()
            };
            binding.links.insert(rel.name.clone(), LinkId(role.clone()));
            placeholders.push(json!({
                "kind": "relationship_link",
                "relationship": rel.name,
                "from": rel.from,
                "to": rel.to,
                "placeholder": role,
                "reason": "Confirm link id matches the drafted @norn/authoring/v2 object link.",
            }));
        }
    }

    let first_time_field = model.datasets.iter().find_map(|ds| {
        ds.fields
            .iter()
            .find(|f| f.dimension.as_ref().is_some_and(|d| d.is_time))
            .and_then(|f| {
                binding
                    .fields
                    .get(&format!("{}.{}", ds.name, f.name))
                    .cloned()
            })
    });
    for metric in &model.metrics {
        binding.policies.insert(
            metric.name.clone(),
            draft_metric_policy(first_time_field.clone()),
        );
        placeholders.push(json!({
            "kind": "metric_governance",
            "metric": metric.name,
            "owner": "TODO_SET_OWNER",
            "certified": false,
            "additivity": "non_additive",
            "reason": "Replace TODO_SET_OWNER, confirm additivity and timeDimension, and set explicit authz/freshness before admission.",
        }));
    }

    let matches_json: Vec<Value> = matches.iter().map(match_proposal_json).collect();
    Ok(crate::abi_json(json!({
        "format": OSI_SCAFFOLD_FORMAT,
        "ok": true,
        "status": ProposalStatus::SuggestedNotAdmitted.as_str(),
        "modelName": model.name,
        "matches": matches_json,
        "binding": binding,
        "governancePlaceholders": placeholders,
        "warnings": warnings,
        "diagnostics": diagnostics_to_json(&[]),
    })))
}
