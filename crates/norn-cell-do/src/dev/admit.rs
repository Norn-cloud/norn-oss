//! Admission of a compiled artifact set by the native checker (the same code
//! as the WASM checker), and the cell model it installs.
//!
//! DEV-ONE-AUTHORITY-1: the compile worker's artifacts are untrusted input.
//! Only what this checker admits reaches [`norn_api::host::DevHost`].
use std::collections::{BTreeMap, BTreeSet};

use norn_api::action_admission::Serving;
use norn_cell::{InstalledDefinitionInput, Model};
use norn_checker::{EntityArtifactSetContext, ReceiptSources};
use norn_ir::{ArtifactEnvelope, ArtifactKind, EntityRoot, ResourceLimitProfile, RuntimeValue};
use norn_ui_checker::check_artifact_set_with_receipt;
use serde_json::{Value, json};

/// A candidate the checker admitted: the model and install input for the
/// next revision.
pub(crate) struct Admitted {
    /// The projected cell model, prepared for governed actions.
    pub(crate) model: Model,
    /// The retained set, receipt and its digest.
    pub(crate) input: InstalledDefinitionInput,
}

/// Why a candidate was not admitted: one diagnostic object per finding,
/// as the checker reports them.
pub(crate) struct Refused {
    pub(crate) diagnostics: Vec<Value>,
}

impl Refused {
    fn one(code: &str, message: impl Into<String>) -> Self {
        Self {
            diagnostics: vec![
                json!({ "code": code, "severity": "error", "message": message.into() }),
            ],
        }
    }
}

/// MAPPING-SOURCE-REF-1: the `sha256` the compiler writes for a mapping
/// bound by reference to a source schema of the same project
/// (`tools/norn-ts` `PENDING_SOURCE_SHA256`).
pub(crate) const PENDING_SOURCE_SHA256: &str = "pending:same-project-source-schema";

/// MAPPING-SOURCE-REF-1: each mapping whose source binding is pending gets
/// the checker's own hash ([`norn_checker::ArtifactRef`]) of the source
/// schema of the set it names. A binding whose schema is not in the set
/// stays pending, and the checker refuses it with the hash it expected.
pub(crate) fn bind_source_schemas(artifacts: &[Value]) -> Vec<Value> {
    let mut schema_hashes: BTreeMap<(&str, &str), String> = BTreeMap::new();
    for artifact in artifacts {
        if artifact.get("kind").and_then(Value::as_str) != Some("source_schema") {
            continue;
        }
        let Some(schema_id) = artifact.get("artifactId").and_then(Value::as_str) else {
            continue;
        };
        let Some(version) = artifact.get("version").and_then(Value::as_str) else {
            continue;
        };
        if schema_hashes.contains_key(&(schema_id, version)) {
            continue;
        }
        if let Ok(envelope) = serde_json::from_value::<ArtifactEnvelope>(artifact.clone())
            && let Ok(reference) = norn_checker::ArtifactRef::of(&envelope)
        {
            schema_hashes.insert((schema_id, version), reference.sha256);
        }
    }
    artifacts
        .iter()
        .map(|artifact| {
            let mut artifact = artifact.clone();
            let pending = artifact.get("kind").and_then(Value::as_str) == Some("mapping")
                && artifact
                    .pointer("/payload/source/sha256")
                    .and_then(Value::as_str)
                    == Some(PENDING_SOURCE_SHA256);
            if pending {
                let schema_id = artifact
                    .pointer("/payload/source/schemaId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let version = artifact
                    .pointer("/payload/source/version")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let found = schema_hashes.get(&(schema_id, version)).cloned();
                if let (Some(sha256), Some(slot)) =
                    (found, artifact.pointer_mut("/payload/source/sha256"))
                {
                    *slot = Value::String(sha256);
                }
            }
            artifact
        })
        .collect()
}

fn trusted_copy(artifact_id: &str) -> Option<&'static Vec<u8>> {
    static BASE: std::sync::OnceLock<BTreeMap<String, Vec<u8>>> = std::sync::OnceLock::new();
    BASE.get_or_init(|| {
        crate::base::SOURCES
            .iter()
            .filter_map(|source| {
                let value = RuntimeValue::from_json_text(source).ok()?;
                let id = serde_json::from_str::<Value>(source)
                    .ok()?
                    .get("artifactId")?
                    .as_str()?
                    .to_owned();
                Some((id, value.canonical_json().ok()?))
            })
            .collect()
    })
    .get(artifact_id)
}

fn matches_trusted_base(envelope: &ArtifactEnvelope, value: &RuntimeValue) -> Result<(), Refused> {
    let Some(expected) = trusted_copy(&envelope.artifact_id) else {
        return Err(Refused::one(
            "norn.dev.untrusted_base",
            format!("{} is not in the host's trusted base", envelope.artifact_id),
        ));
    };
    if value.canonical_json().ok().as_deref() == Some(expected.as_slice()) {
        Ok(())
    } else {
        Err(Refused::one(
            "norn.dev.untrusted_base",
            format!(
                "{} differs from the host's trusted base copy",
                envelope.artifact_id
            ),
        ))
    }
}

/// Admit `artifacts` with the shared checker. Any `core.` or `std.` artifact is
/// the retained trusted base, as the cell host treats it.
///
/// `keeps` is whether the live cell already records the call record's
/// `principalInputs` column ([`keeps`]): the candidate model keeps it then,
/// so a set that no longer declares principal inputs still installs.
pub(crate) fn admit(
    artifacts: &[Value],
    installed_at: u64,
    keeps: Serving,
) -> Result<Admitted, Refused> {
    let artifacts = bind_source_schemas(artifacts);
    let envelopes: Vec<ArtifactEnvelope> = artifacts
        .iter()
        .map(|artifact| serde_json::from_value(artifact.clone()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| {
            Refused::one(
                "norn.dev.artifact_shape",
                format!("the compiled artifacts are not artifact envelopes: {error}"),
            )
        })?;
    let values = artifacts
        .into_iter()
        .map(RuntimeValue::from_json)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| {
            Refused::one(
                "norn.dev.artifact_shape",
                format!("an artifact is not exact JSON: {error}"),
            )
        })?;
    let trusted = |envelope: &ArtifactEnvelope| {
        envelope.artifact_id.starts_with("core.") || envelope.artifact_id.starts_with("std.")
    };
    let (mut base, mut candidates, mut base_values, mut candidate_values) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for (envelope, value) in envelopes.iter().zip(values.iter()) {
        if trusted(envelope) {
            matches_trusted_base(envelope, value)?;
            base.push(envelope.clone());
            base_values.push(value.clone());
        } else {
            candidates.push(envelope.clone());
            candidate_values.push(value.clone());
        }
    }
    let sources = ReceiptSources::new(&candidate_values, &base_values)
        .map_err(|error| Refused::one("norn.dev.receipt", error.to_string()))?;
    let checked = check_artifact_set_with_receipt(
        &sources,
        &EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: &base,
            tenant: None,
        },
        &ResourceLimitProfile::norn_limits_v1(),
    )
    .map_err(|error| Refused::one("norn.dev.receipt", error.to_string()))?;
    if !checked.receipt.admitted {
        return Err(Refused {
            diagnostics: checked
                .diagnostics
                .iter()
                .map(norn_checker::Diagnostic::to_json)
                .collect(),
        });
    }
    let definitions = checked_definitions(&envelopes)?;
    let text = |bytes: Vec<u8>| {
        String::from_utf8(bytes)
            .map_err(|error| Refused::one("norn.dev.receipt", error.to_string()))
    };
    let receipt = text(
        checked
            .receipt
            .canonical_json()
            .map_err(|error| Refused::one("norn.dev.receipt", error.to_string()))?,
    )?;
    let canonical_set = text(
        RuntimeValue::Array(values)
            .canonical_json()
            .map_err(|error| Refused::one("norn.dev.receipt", error.to_string()))?,
    )?;
    let input = InstalledDefinitionInput {
        canonical_set,
        registry: vec![],
        receipt_sha256: checked
            .receipt
            .content_sha256()
            .map_err(|error| Refused::one("norn.dev.receipt", error.to_string()))?,
        admission_receipt: Some(receipt),
        readmission: None,
        diff: json!({}),
        installed_at,
        layout: None,
    };
    let model = serving(&definitions, &envelopes, keeps)
        .map_err(|message| Refused::one("norn.dev.model", message))?;
    Ok(Admitted { model, input })
}

/// The model of the admitted set's own definitions. As the hosted admission
/// does, a principal catalog the action policy could not compile is refused
/// here, before anything is installed.
fn checked_definitions(envelopes: &[ArtifactEnvelope]) -> Result<Model, Refused> {
    use norn_api::kernel_set::{KernelRefusal, check_principal_catalog};
    let definitions =
        definitions_model(envelopes).map_err(|message| Refused::one("norn.dev.model", message))?;
    check_principal_catalog(envelopes, &definitions).map_err(|refusal| match refusal {
        KernelRefusal::Refused(findings) => Refused {
            diagnostics: findings
                .iter()
                .map(norn_checker::Diagnostic::to_json)
                .collect(),
        },
        KernelRefusal::Invalid(detail) => Refused::one("norn.dev.model", detail),
    })?;
    Ok(definitions)
}

pub(crate) fn derived_checks(artifacts: &[Value]) -> Vec<Value> {
    let envelopes: Result<Vec<ArtifactEnvelope>, _> = bind_source_schemas(artifacts)
        .into_iter()
        .map(serde_json::from_value)
        .collect();
    envelopes.map_or_else(
        |_error| Vec::new(),
        |envelopes| norn_checker::grades::derived_checks(&envelopes, &BTreeSet::new()),
    )
}

pub(crate) fn report_derived_checks(out: &mut super::Events, artifacts: &[Value]) {
    let checks = derived_checks(artifacts);
    let findings: Vec<String> = checks
        .iter()
        .flat_map(|check| {
            let grade = check
                .get("grade")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            check
                .get("findings")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(move |finding| {
                    let field = |key: &str| finding.get(key).and_then(Value::as_str).unwrap_or("");
                    format!("  {grade} {}: {}", field("code"), field("message"))
                })
        })
        .collect();
    if findings.is_empty() {
        return;
    }
    out.emit(
        &json!({ "event": "checks", "checks": checks }),
        &format!(
            "· checks: {} derived, {} finding(s)\n{}",
            checks.len(),
            findings.len(),
            findings.join("\n")
        ),
    );
}

/// Whether the cell `serving` holds already records the call record's
/// `principalInputs` column. Every later revision keeps it (PRINCIPAL-INPUT-1).
pub(crate) fn keeps(serving: &super::http::Serving) -> Serving {
    serving
        .read()
        .ok()
        .and_then(|guard| guard.as_ref().and_then(|host| host.serving().ok()))
        .unwrap_or(Serving::ACTIONS)
}

/// HOST-REOPEN-1: the model a restarted dev host reopens `active` under: the
/// one its recorded model hash names, with or without the kept
/// `principalInputs` column.
pub(crate) fn installed_model(active: &norn_cell::InstalledDefinitionSet) -> Result<Model, String> {
    let artifacts = retained_envelopes(&active.canonical_set)?;
    let definitions = definitions_model(&artifacts)?;
    norn_api::action_admission::prepare_action_model_installed(
        &definitions,
        &artifacts,
        &active.model_hash,
    )
    .map_err(|refusal| refusal.message)
}

/// `definitions` with the kernel's action receipt and owned-row types, and
/// the call record's `principalInputs` column when the set declares principal
/// inputs or the cell already `keeps` it.
fn serving(
    definitions: &Model,
    artifacts: &[ArtifactEnvelope],
    keeps: Serving,
) -> Result<Model, String> {
    norn_api::action_admission::prepare_action_model_keeping(definitions, artifacts, keeps)
        .map_err(|refusal| refusal.message)
}

/// The cell model of an admitted set's entity roots and governing laws,
/// before the kernel's own types are added.
fn definitions_model(artifacts: &[ArtifactEnvelope]) -> Result<Model, String> {
    let (mut objects, mut interfaces, mut properties) = (Vec::new(), Vec::new(), Vec::new());
    for artifact in artifacts
        .iter()
        .filter(|a| a.kind() == ArtifactKind::Entity)
    {
        let root: EntityRoot = serde_json::to_value(artifact.payload.to_json_value())
            .and_then(serde_json::from_value)
            .map_err(|error| format!("{}: {error}", artifact.artifact_id))?;
        match root {
            EntityRoot::V2(root) => objects.push(root.object_type),
            EntityRoot::V2Interface(root) => interfaces.push(root.interface),
            EntityRoot::V2PropertyTypes(root) => properties.extend(root.property_types),
            // A markings catalog declares no object type; reads take it from
            // the retained set, as the hosted path does.
            EntityRoot::V2Markings(_) => {}
            EntityRoot::V2Extension(_) | EntityRoot::V1(_) => {
                return Err(format!(
                    "{} uses an entity form the dev host does not serve yet (extensions or EntityIR v1)",
                    artifact.artifact_id
                ));
            }
        }
    }
    Model::from_definitions_with_interfaces(&objects, &properties, &interfaces)
        .and_then(|model| model.with_governing_laws(artifacts))
        .map_err(|error| error.to_string())
}

/// The envelopes of a retained canonical set.
pub(crate) fn retained_envelopes(canonical_set: &str) -> Result<Vec<ArtifactEnvelope>, String> {
    serde_json::from_str(canonical_set)
        .map_err(|error| format!("the retained set does not decode: {error}"))
}

/// Attach `source` (project-relative file and line) to each checker
/// diagnostic whose artifact and JSON pointer the compile's source map names:
/// the longest matching pointer wins.
pub(crate) fn source_mapped(diagnostics: Vec<Value>, source_map: &[Value]) -> Vec<Value> {
    let mut by_artifact: BTreeMap<&str, Vec<(&str, &Value)>> = BTreeMap::new();
    for entry in source_map {
        if let (Some(artifact), Some(pointer), Some(at)) = (
            entry.get("artifactId").and_then(Value::as_str),
            entry.get("pointer").and_then(Value::as_str),
            entry.get("at"),
        ) {
            by_artifact.entry(artifact).or_default().push((pointer, at));
        }
    }
    diagnostics
        .into_iter()
        .map(|mut diagnostic| {
            let found = {
                let artifact = diagnostic
                    .get("artifactId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let pointer = diagnostic
                    .get("span")
                    .and_then(|span| span.get("pointer"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                by_artifact.get(artifact).and_then(|entries| {
                    entries
                        .iter()
                        .filter(|(at, _)| {
                            pointer == *at
                                || pointer
                                    .strip_prefix(*at)
                                    .is_some_and(|rest| rest.starts_with('/'))
                        })
                        .max_by_key(|(at, _)| at.len())
                        .map(|(_, value)| (*value).clone())
                })
            };
            if let (Some(at), Some(object)) = (found, diagnostic.as_object_mut()) {
                object.insert("source".to_owned(), at);
            }
            diagnostic
        })
        .collect()
}

#[cfg(test)]
#[path = "principal_inputs_tests.rs"]
pub(in crate::dev) mod principal_inputs_tests;

#[cfg(test)]
mod trusted_base_tests {
    use serde_json::Value;

    use super::admit;

    fn units() -> Value {
        serde_json::from_str(include_str!(
            "../../../../registry/core/artifacts/core.units.json"
        ))
        .expect("core.units")
    }

    #[test]
    fn the_worker_trusted_base_list_is_the_host_trusted_base() {
        let listed: Value =
            serde_json::from_str(include_str!("../../../../registry/core/trusted-base.json"))
                .expect("trusted-base.json");
        let mut host: Vec<String> = crate::base::SOURCES
            .iter()
            .map(|source| {
                serde_json::from_str::<Value>(source).expect("base source")["artifactId"]
                    .as_str()
                    .expect("artifactId")
                    .to_owned()
            })
            .collect();
        host.sort();
        let listed: Vec<String> = listed["artifactIds"]
            .as_array()
            .expect("artifactIds")
            .iter()
            .map(|id| id.as_str().expect("id").to_owned())
            .collect();
        assert_eq!(
            listed, host,
            "regenerate registry/core/trusted-base.json from base::SOURCES"
        );
    }

    #[test]
    fn a_project_copy_of_a_base_artifact_must_match_the_trusted_base() {
        let mut shadowed = units();
        shadowed["name"] = Value::from("Shadowed units");
        let refused = admit(&[shadowed], 1_000, super::Serving::ACTIONS)
            .map(|_admitted| ())
            .map_err(|refused| refused.diagnostics)
            .expect_err("a differing core.units is refused");
        assert_eq!(refused[0]["code"], "norn.dev.untrusted_base", "{refused:?}");
        let mut invented = units();
        invented["artifactId"] = Value::from("core.project_units");
        let refused = admit(&[invented], 1_000, super::Serving::ACTIONS)
            .map(|_admitted| ())
            .map_err(|refused| refused.diagnostics)
            .expect_err("a core artifact the host does not carry is refused");
        assert_eq!(refused[0]["code"], "norn.dev.untrusted_base", "{refused:?}");
        let same = admit(&[units()], 1_000, super::Serving::ACTIONS)
            .map_err(|refused| refused.diagnostics);
        assert!(
            same.as_ref().map_or_else(
                |diagnostics| diagnostics
                    .iter()
                    .all(|d| d["code"] != "norn.dev.untrusted_base"),
                |_admitted| true
            ),
            "{:?}",
            same.err()
        );
    }
}
