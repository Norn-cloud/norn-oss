//! The `source_schema` and `mapping` artifact-set check:
//! run by [`crate::check_artifact_set`] over the candidates and
//! the installed base. See the [`super`] module docs.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use norn_ir::definition_catalog::{Member, MemberRef};
use norn_ir::mapping::{LawInterpretationIr, MappingDocument, MappingIr};
use norn_ir::source_schema::SourceSchemaIr;
use norn_ir::{ArtifactEnvelope, ArtifactKind, ArtifactPayload};

use super::{CompiledMapping, MappingModel, check_mapping_local, codes, compile_mapping};
use crate::entity_scopes::{ScopedView, ScopedViews};
use crate::lint::mapping::codes as lint_codes;
use crate::lint::{LintInput, MappingCoverage, lint_mapping_coverage_only};
use crate::property_types::error;
use crate::receipt::ArtifactRef;
use crate::source_schema::check_source_schema;
use crate::{Diagnostic, Span};

mod artifact_findings;
use artifact_findings::{dependency_findings, in_payload, key_findings};

/// `SemVer` 2.0.0 (<https://semver.org>, the suggested regular expression).
pub(super) static SEMVER: LazyLock<Option<regex_lite::Regex>> = LazyLock::new(|| {
    regex_lite::Regex::new(
        r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-(0|[1-9][0-9]*|[0-9]*[a-zA-Z-][0-9a-zA-Z-]*)(\.(0|[1-9][0-9]*|[0-9]*[a-zA-Z-][0-9a-zA-Z-]*))*)?(\+[0-9a-zA-Z-]+(\.[0-9a-zA-Z-]+)*)?$",
    )
    .ok()
});

/// The provenance key of a `mapping` artifact: `<artifactId>@<version>`,
/// the `mappingVersion` of every fact it produces. The set check rejects an
/// id containing `@` and a version that is not `SemVer`
/// ([`codes::INVALID_KEY`]), so the key determines the pair.
#[must_use]
pub fn mapping_key(artifact: &ArtifactEnvelope) -> String {
    format!("{}@{}", artifact.artifact_id, artifact.version)
}

/// Check every candidate `source_schema` artifact (its document checks)
/// and every candidate `mapping` artifact (its key, its source binding, and
/// [`super::check_mapping`] against the bound schema and the [`MappingModel`] of
/// every `entity` artifact of the base and the set). Payloads that do not
/// decode are the per-artifact typed-root findings and are skipped here.
/// Findings carry the artifact id and point into the envelope.
#[must_use]
pub fn check_mapping_artifacts(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    registry: &BTreeSet<norn_ir::PropertyTypeName>,
) -> Vec<Diagnostic> {
    check_mapping_artifacts_in(
        artifacts,
        base,
        registry,
        &ScopedViews::new(artifacts, base, &BTreeSet::new()),
    )
}

/// [`check_mapping_artifacts`] reading the shared registry-free `views` of
/// the same set: mappings that share a scope share its view.
pub(crate) fn check_mapping_artifacts_in<'a>(
    artifacts: &'a [ArtifactEnvelope],
    base: &'a [ArtifactEnvelope],
    registry: &BTreeSet<norn_ir::PropertyTypeName>,
    views: &ScopedViews<'a>,
) -> Vec<Diagnostic> {
    debug_assert!(views.serves(artifacts, base, &BTreeSet::new()));
    let mut out = check_source_documents(artifacts, base);
    let work = crate::consistency::chase::AdmissionWork::new(100_000);
    let mappings: Vec<(&ArtifactEnvelope, MappingIr)> = artifacts
        .iter()
        .filter_map(|artifact| mapping_payload(artifact).map(|mapping| (artifact, mapping)))
        .collect();
    if mappings.is_empty() {
        return out;
    }
    let mut path_refused = false;
    let batch_size = crate::artifact_set::parallel::workers(mappings.len().clamp(1, 4));
    for batch in mappings.chunks(batch_size) {
        let jobs: Vec<_> = batch
            .iter()
            .map(|(artifact, mapping)| {
                let view = views.known(artifact);
                let model = view.mapping_model();
                let mut prefix = Vec::new();
                if let Ok(model) = model {
                    prefix.extend(missing_path_bindings(artifact, mapping, model, view));
                }
                if !path_refused {
                    let findings = path_findings(artifact, mapping, view, registry, &work);
                    path_refused = findings
                        .iter()
                        .any(|d| d.code == crate::consistency::codes::CHASE_REFUSED);
                    prefix.extend(findings);
                }
                prefix.extend(key_findings(artifact));
                prefix.extend(dependency_findings(artifact, mapping));

                let program = match (model, resolve_source(mapping, artifacts, base)) {
                    (Ok(model), Ok(source)) => {
                        compile_program(artifact, mapping, &source, model, view)
                            .map(|compiled| (compiled, generated_action_base(view)))
                    }
                    (Err(model_findings), _) => {
                        let mut findings = check_mapping_local(mapping);
                        findings.extend(model_findings.iter().cloned());
                        Err(findings)
                    }
                    (Ok(_), Err(finding)) => {
                        let mut findings = check_mapping_local(mapping);
                        findings.push(*finding);
                        Err(findings)
                    }
                };
                (prefix, program)
            })
            .collect();

        let checked = crate::artifact_set::parallel::ordered_map(&jobs, |(_, program)| {
            program
                .as_ref()
                .map(|(compiled, entities)| generated_action_findings(compiled, entities))
                .ok()
        });
        for (((artifact, _), (prefix, program)), checked) in batch.iter().zip(jobs).zip(checked) {
            out.extend(prefix);
            let findings = match program {
                Ok((compiled, _)) => {
                    let errors = checked.unwrap_or_default();
                    if errors.is_empty() {
                        coverage_findings(artifact, &compiled, views.known(artifact))
                    } else {
                        errors
                    }
                }
                Err(findings) => findings,
            };
            out.extend(
                findings
                    .into_iter()
                    .map(|finding| in_payload(finding, artifact)),
            );
        }
    }
    out
}

fn check_source_documents(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for artifact in artifacts {
        if artifact.kind() == ArtifactKind::Mapping
            && let Ok(MappingDocument::LawInterpretation(document)) =
                serde_json::to_value(artifact.payload.to_json_value())
                    .and_then(serde_json::from_value::<MappingDocument>)
        {
            out.extend(interpretation_endpoints(artifact, &document, base));
            if !interpretation_members(artifact, &document, base) {
                out.push(in_payload(error(
                    "core.composition.mapping_gap",
                    "interpretation must cover the retained source contract exactly with unique compatible target members".to_owned(),
                    Span::pointer("/members"),
                ), artifact));
            }
            out.extend(key_findings(artifact));
            out.push(in_payload(
                error(
                    "mapping.interpretation.unsupported",
                    "law interpretations require member conformance and preservation obligations"
                        .to_owned(),
                    Span::pointer("/role"),
                ),
                artifact,
            ));
        }
        if let Some(document) = source_payload(artifact) {
            out.extend(
                check_source_schema(&document)
                    .into_iter()
                    .map(|finding| in_payload(finding, artifact)),
            );
        }
    }
    out
}

/// Derive obligations from the mapped types, independent of optional bindings.
/// The model's lineage includes the type itself and every ancestor.
fn missing_path_bindings(
    artifact: &ArtifactEnvelope,
    mapping: &MappingIr,
    model: &MappingModel,
    view: &ScopedView<'_>,
) -> Vec<Diagnostic> {
    let declarations: Vec<_> = view
        .pool()
        .iter()
        .copied()
        .filter_map(crate::consistency::path_equation_declaration)
        .filter_map(|(declaration, owner, value)| {
            let equations: Vec<norn_ir::entity::PathEquation> =
                serde_json::from_value(serde_json::to_value(value).ok()?).ok()?;
            (!equations.is_empty()).then_some((declaration, owner, equations))
        })
        .collect();
    if declarations.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::new();
    for (index, map) in mapping.maps.iter().enumerate() {
        let Some(name) = model.object_types.get(&map.target.entity) else {
            continue;
        };
        let Some(target) = model.types.get(name.as_str()) else {
            continue;
        };
        let mut equations = Vec::new();
        let mut owners = BTreeSet::new();
        for (declaration, owner, declared) in &declarations {
            if target.lineage.contains(owner) {
                owners.insert(declaration.artifact_id.as_str());
                equations.extend(declared.iter().map(|e| e.id.as_str()));
            }
        }
        let covered = mapping.path_mappings.iter().any(|binding| {
            binding.target_entities.contains(&map.target.entity)
                && binding.mapping.objects.contains_key(name.as_str())
                && owners
                    .iter()
                    .all(|owner| binding.target_entities.iter().any(|id| id == owner))
        });
        if !equations.is_empty() && !covered {
            out.push(in_payload(
                error(
                    "consistency.path_mapping.missing_binding",
                    format!(
                        "missing path-equation binding for {} (equation {})",
                        map.target.entity,
                        equations.join(", ")
                    ),
                    Span::from_segments(["maps", &index.to_string(), "target", "entity"]),
                ),
                artifact,
            ));
        }
    }
    out
}

/// Run required obligations even when other mapping checks also refuse.
fn path_findings(
    artifact: &ArtifactEnvelope,
    mapping: &MappingIr,
    view: &ScopedView<'_>,
    registry: &BTreeSet<norn_ir::PropertyTypeName>,
    work: &crate::consistency::chase::AdmissionWork,
) -> Vec<Diagnostic> {
    use crate::consistency::{ChaseBudget, PATH_MAPPING_INVALID, path_mapping::admit_with_work};
    if mapping.path_mappings.is_empty() {
        return Vec::new();
    }
    let mapping_pin = path_pin(artifact);
    let resolve = |ids: &[String]| -> Result<Vec<ArtifactEnvelope>, Vec<Diagnostic>> {
        ids.iter()
            .map(|id| {
                let entity = view
                    .pool()
                    .iter()
                    .find(|a| {
                        a.artifact_id == *id
                            && matches!(a.payload, ArtifactPayload::Entity(_))
                            && artifact
                                .dependencies
                                .iter()
                                .find(|d| d.artifact_id == *id && d.kind == ArtifactKind::Entity)
                                .and_then(|d| d.version.as_deref())
                                .is_none_or(|version| a.version == version)
                    })
                    .ok_or_else(|| {
                        vec![error(
                            PATH_MAPPING_INVALID,
                            format!("unresolved path catalog entity {id:?}"),
                            Span::pointer("/pathMappings"),
                        )]
                    })?;
                norn_canonical::meter_json_verbatim(work, entity).map_err(|cause| {
                    vec![error(
                        crate::consistency::codes::CHASE_REFUSED,
                        format!("path catalog metering refused: {cause}; consistency is unknown"),
                        Span::pointer("/pathMappings"),
                    )]
                })?;
                Ok((**entity).clone())
            })
            .collect()
    };
    let mut out = Vec::new();
    for (index, binding) in mapping.path_mappings.iter().enumerate() {
        let locate = |mut d: Diagnostic| {
            d.span = Some(Span::from_segments(["pathMappings", &index.to_string()]));
            in_payload(d, artifact)
        };
        let result = (|| {
            let source = resolve(&binding.source_entities)?;
            let target = resolve(&binding.target_entities)?;
            let evidence = admit_with_work(
                &source,
                &target,
                &binding.mapping,
                registry,
                ChaseBudget::default(),
                work,
            )?;
            let mut pins: Vec<_> = source
                .iter()
                .chain(&target)
                .map(path_pin)
                .collect::<Result<_, _>>()?;
            pins.push(mapping_pin.clone()?);
            let mut diagnostics = evidence.coverage;
            diagnostics.push(crate::consistency::finding(
                "consistency.path_mapping.preserved",
                crate::DiagnosticSeverity::Info,
                format!(
                    "{}; obligations={}; inputs={pins:?}",
                    evidence.evidence.as_str(),
                    evidence.obligations
                ),
                None,
            ));
            Ok::<_, Vec<Diagnostic>>(diagnostics)
        })();
        match result {
            Ok(findings) => out.extend(findings.into_iter().map(locate)),
            Err(findings) => {
                let exhausted = findings
                    .iter()
                    .any(|d| d.code == crate::consistency::codes::CHASE_REFUSED);
                out.extend(findings.into_iter().map(|mut d| {
                    d.severity = crate::DiagnosticSeverity::Error;
                    locate(d)
                }));
                if exhausted {
                    break;
                }
            }
        }
    }
    out
}

fn path_pin(artifact: &ArtifactEnvelope) -> Result<ArtifactRef, Vec<Diagnostic>> {
    ArtifactRef::of(artifact).map_err(|_error| {
        vec![error(
            crate::consistency::PATH_MAPPING_INVALID,
            "cannot hash path inputs".into(),
            Span::pointer("/pathMappings"),
        )]
    })
}

/// MAP-TOTAL-1: totality comes from retained definitions, never a supplied list.
/// This cut checks identity bindings; transformations remain unsupported.
fn interpretation_members(
    owner: &ArtifactEnvelope,
    document: &LawInterpretationIr,
    base: &[ArtifactEnvelope],
) -> bool {
    let Some(source) = layer_members(&document.source_layer, base) else {
        return false;
    };
    let Some(target) = layer_members(&document.target_layer, base) else {
        return false;
    };
    let mut seen = BTreeSet::new();
    let mut images = BTreeSet::new();
    document.members.iter().all(|binding| {
        binding.transform.is_none()
            && source.contains(&binding.source)
            && target.contains(&binding.target)
            && std::mem::discriminant(&binding.source.member)
                == std::mem::discriminant(&binding.target.member)
            && seen.insert(binding.source.clone())
            && images.insert(binding.target.clone())
    }) && seen == source
        && interpretation_contracts(owner, document, base)
}

/// MAP-UNITS / EVENT-MULTI: member owners, scalar units and relation roles
/// come from resolved contracts. This identity profile never invents conversions.
fn interpretation_contracts(
    owner: &ArtifactEnvelope,
    document: &LawInterpretationIr,
    base: &[ArtifactEnvelope],
) -> bool {
    let catalog = ScopedView::of(owner, &[], base, &BTreeSet::new()).into_catalog();
    let mut owner_pairs = BTreeSet::new();
    let mut type_pairs = BTreeSet::new();
    for b in &document.members {
        owner_pairs.insert((&b.source, &b.target));
        if let (Member::Type { type_name: a }, Member::Type { type_name: b }) =
            (&b.source.member, &b.target.member)
        {
            type_pairs.insert((a.as_str(), b.as_str()));
        }
    }
    let lifecycle = |ty: &str, name: &str| {
        catalog
            .object_type_named(ty)
            .and_then(Result::ok)
            .and_then(|o| o.lifecycle(name))
    };
    document.members.iter().all(|binding| {
        let (Some(so), Some(to)) = (member_owner(&binding.source), member_owner(&binding.target))
        else {
            return false;
        };
        if !owner_pairs.contains(&(&so, &to)) {
            return false;
        }
        match (&binding.source.member, &binding.target.member) {
            (Member::Type { .. }, Member::Type { .. }) => true,
            (Member::Property { .. }, Member::Property { .. }) => {
                let source = property_signature(&binding.source, &catalog, base);
                source.is_some() && source == property_signature(&binding.target, &catalog, base)
            }
            (Member::Link { .. }, Member::Link { .. }) => {
                let (Some((src, arity)), Some((dst, dst_arity))) = (
                    link_signature(&binding.source, &catalog, base),
                    link_signature(&binding.target, &catalog, base),
                ) else {
                    return false;
                };
                arity == dst_arity
                    && (type_pairs.contains(&(src.as_str(), dst.as_str()))
                        || (src == dst && catalog.target_types(&src).is_some()))
            }
            _ => {
                let (Some((sk, st, sl, si)), Some((tk, tt, tl, ti))) = (
                    lifecycle_member(&binding.source.member),
                    lifecycle_member(&binding.target.member),
                ) else {
                    return false;
                };
                sk == tk && sl == tl && si == ti && {
                    let src = lifecycle(st, sl);
                    src.is_some() && src == lifecycle(tt, tl)
                }
            }
        }
    })
}

fn lifecycle_member(member: &Member) -> Option<(bool, &str, &str, &str)> {
    if let Member::State {
        type_name,
        lifecycle,
        state,
    } = member
    {
        Some((false, type_name, lifecycle, state))
    } else if let Member::Transition {
        type_name,
        lifecycle,
        transition,
    } = member
    {
        Some((true, type_name, lifecycle, transition))
    } else {
        None
    }
}

fn member_owner(at: &MemberRef) -> Option<MemberRef> {
    let name = match &at.member {
        Member::Type { type_name }
        | Member::Property { type_name, .. }
        | Member::Link { type_name, .. }
        | Member::State { type_name, .. }
        | Member::Transition { type_name, .. } => type_name,
        Member::Artifact {} | Member::ObjectMap { .. } | Member::Law { .. } => return None,
    };
    Some(MemberRef {
        member: Member::Type {
            type_name: name.clone(),
        },
        ..at.clone()
    })
}

fn interface_root(
    at: &MemberRef,
    base: &[ArtifactEnvelope],
) -> Option<norn_ir::EntityInterfaceRootV2> {
    let definition = base
        .iter()
        .find(|a| a.artifact_id == at.artifact_id && a.version == at.version)?;
    let crate::entity_artifacts::Decoded::Root(root) =
        crate::entity_artifacts::decode_v2(definition)
    else {
        return None;
    };
    let norn_ir::EntityRoot::V2Interface(root) = *root else {
        return None;
    };
    Some(root)
}

fn property_signature(
    at: &MemberRef,
    catalog: &crate::entity_instance::EffectiveCatalog,
    base: &[ArtifactEnvelope],
) -> Option<(norn_ir::PropertyType, bool)> {
    let Member::Property {
        type_name,
        property,
    } = &at.member
    else {
        return None;
    };
    if let Some(Ok(object)) = catalog.object_type_named(type_name) {
        let p = object
            .properties
            .iter()
            .find(|p| p.id.as_str() == property)?;
        let crate::entity_instance::EffectiveKind::Base(kind) = &p.kind else {
            return None;
        };
        return Some((kind.clone(), p.nullable));
    }
    let root = interface_root(at, base)?;
    let p = root
        .interface
        .properties
        .iter()
        .find(|p| p.id.as_str() == property)?;
    let kind = crate::property_types::resolved_property_type(&p.property_type, &[])?;
    Some((kind.clone(), p.constraints.nullable))
}

fn link_signature(
    at: &MemberRef,
    catalog: &crate::entity_instance::EffectiveCatalog,
    base: &[ArtifactEnvelope],
) -> Option<(String, norn_ir::LinkCardinality)> {
    let Member::Link { type_name, link } = &at.member else {
        return None;
    };
    if let Some(links) = catalog.links_for_object_type(type_name) {
        let l = links.iter().find(|l| l.id.as_str() == link)?;
        if l.acyclic || l.inverse.is_some() || !l.properties.is_empty() {
            return None;
        }
        return Some((l.target.as_str().to_owned(), l.cardinality));
    }
    let root = interface_root(at, base)?;
    let l = root
        .interface
        .links
        .iter()
        .find(|l| l.id.as_str() == link)?;
    Some((l.target.as_str().to_owned(), l.cardinality))
}

fn layer_members(
    pin: &norn_ir::mapping::InterpretationEndpoint,
    base: &[ArtifactEnvelope],
) -> Option<BTreeSet<MemberRef>> {
    use norn_ir::{BusinessPackRoot, PackArtifactKind};
    let layers: Vec<_> = base
        .iter()
        .filter(|a| a.artifact_id == pin.artifact_id && a.version == pin.version)
        .collect();
    let [layer] = layers.as_slice() else {
        return None;
    };
    let root: BusinessPackRoot = serde_json::to_value(layer.payload.to_json_value())
        .ok()
        .and_then(|v| serde_json::from_value(v).ok())?;
    let BusinessPackRoot::Composition(pack) = root else {
        return None;
    };
    let catalog = ScopedView::of(layer, &[], base, &BTreeSet::new()).into_catalog();
    let mut members = BTreeSet::new();
    for reference in pack.artifacts {
        if reference.kind == PackArtifactKind::BusinessPack {
            return None;
        }
        if reference.kind != PackArtifactKind::Entity {
            continue;
        }
        let definitions: Vec<_> = base
            .iter()
            .filter(|a| {
                a.artifact_id == reference.artifact_id
                    && a.version == reference.version
                    && a.kind() == ArtifactKind::Entity
            })
            .collect();
        let [definition] = definitions.as_slice() else {
            return None;
        };
        let crate::entity_artifacts::Decoded::Root(root) =
            crate::entity_artifacts::decode_v2(definition)
        else {
            return None;
        };
        members.extend(definition_members(&reference, &root, &catalog)?);
    }
    (!members.is_empty()).then_some(members)
}

fn definition_members(
    reference: &norn_ir::PackArtifactRef,
    root: &norn_ir::EntityRoot,
    catalog: &crate::entity_instance::EffectiveCatalog,
) -> Option<BTreeSet<MemberRef>> {
    use norn_ir::EntityRoot;
    let mut members = BTreeSet::new();
    let mut add = |member| {
        members.insert(MemberRef {
            artifact_id: reference.artifact_id.clone(),
            version: reference.version.clone(),
            member,
        });
    };
    let (name, properties, links) = match root {
        EntityRoot::V2(_) => {
            let effective = catalog.object_type(&reference.artifact_id)?.ok()?;
            let name = effective.name.as_str().to_owned();
            for machine in &effective.lifecycles {
                let lifecycle = machine.lifecycle.property.as_str().to_owned();
                for state in &machine.states {
                    add(Member::State {
                        type_name: name.clone(),
                        lifecycle: lifecycle.clone(),
                        state: state.clone(),
                    });
                }
                for transition in &machine.lifecycle.transitions {
                    add(Member::Transition {
                        type_name: name.clone(),
                        lifecycle: lifecycle.clone(),
                        transition: transition.id.as_str().to_owned(),
                    });
                }
            }
            (
                name,
                effective
                    .properties
                    .iter()
                    .map(|p| p.id.as_str().to_owned())
                    .collect::<Vec<_>>(),
                catalog
                    .links_for_object_type(effective.name.as_str())?
                    .iter()
                    .map(|l| l.id.as_str().to_owned())
                    .collect::<Vec<_>>(),
            )
        }
        EntityRoot::V2Interface(root) if root.interface.extends.is_empty() => (
            root.interface.name.as_str().to_owned(),
            root.interface
                .properties
                .iter()
                .map(|p| p.id.as_str().to_owned())
                .collect(),
            root.interface
                .links
                .iter()
                .map(|l| l.id.as_str().to_owned())
                .collect(),
        ),
        EntityRoot::V2PropertyTypes(_) | EntityRoot::V2Markings(_) => return Some(members),
        EntityRoot::V1(_) | EntityRoot::V2Extension(_) | EntityRoot::V2Interface(_) => return None,
    };
    add(Member::Type {
        type_name: name.clone(),
    });
    for property in properties {
        add(Member::Property {
            type_name: name.clone(),
            property,
        });
    }
    for link in links {
        add(Member::Link {
            type_name: name.clone(),
            link,
        });
    }
    Some(members)
}

fn interpretation_endpoints(
    artifact: &ArtifactEnvelope,
    document: &LawInterpretationIr,
    base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for (at, pin) in [
        ("/sourceLayer", &document.source_layer),
        ("/targetLayer", &document.target_layer),
    ] {
        let retained: Vec<_> = base
            .iter()
            .filter(|a| a.artifact_id == pin.artifact_id && a.version == pin.version)
            .collect();
        let dependencies: Vec<_> = artifact
            .dependencies
            .iter()
            .filter(|d| d.artifact_id == pin.artifact_id)
            .collect();
        let exact_dependency = matches!(dependencies.as_slice(), [dependency]
            if dependency.kind == ArtifactKind::BusinessPack && dependency.required
                && dependency.version.as_deref() == Some(pin.version.as_str()));
        let exact_retained = matches!(retained.as_slice(), [layer]
            if layer.kind() == ArtifactKind::BusinessPack
                && ArtifactRef::of(layer).is_ok_and(|r| r.sha256 == pin.sha256));
        let exact_version = SEMVER.as_ref().is_some_and(|g| g.is_match(&pin.version));
        if !exact_dependency || !exact_retained || !exact_version {
            out.push(in_payload(error(
                "mapping.interpretation.invalid_endpoint",
                format!("interpretation endpoint {:?} requires one retained business pack, an exact required dependency and matching version/content identity", pin.artifact_id),
                Span::pointer(at),
            ), artifact));
        }
    }
    out
}

/// Compile the candidate `mapping` artifact `mapping` against the set: its
/// bound source schema and the [`MappingModel`] of every `entity` artifact
/// of `artifacts` and `base`.
///
/// # Errors
///
/// The model, source-binding, and mapping findings (as
/// [`check_mapping_artifacts`] reports them for this mapping, without the
/// coverage rules).
pub fn compile_mapping_artifact(
    mapping: &ArtifactEnvelope,
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Result<CompiledMapping, Vec<Diagnostic>> {
    let locate = |findings: Vec<Diagnostic>| -> Vec<Diagnostic> {
        findings
            .into_iter()
            .map(|finding| in_payload(finding, mapping))
            .collect()
    };
    let Some(document) = mapping_payload(mapping) else {
        return Err(locate(vec![error(
            codes::INVALID_DOCUMENT,
            "the payload is not a MappingIR document".to_owned(),
            Span::pointer(""),
        )]));
    };
    let view = ScopedView::of(mapping, artifacts, base, &BTreeSet::new());
    let model = MappingModel::of(&view).map_err(locate)?;
    let source =
        resolve_source(&document, artifacts, base).map_err(|finding| locate(vec![*finding]))?;
    let compiled = compile_program(mapping, &document, &source, &model, &view).map_err(locate)?;
    let errors = generated_action_findings(&compiled, &generated_action_base(&view));
    if errors.is_empty() {
        Ok(compiled)
    } else {
        Err(locate(errors))
    }
}

fn compile_program(
    artifact: &ArtifactEnvelope,
    mapping: &MappingIr,
    source: &SourceSchemaIr,
    model: &MappingModel,
    view: &ScopedView<'_>,
) -> Result<CompiledMapping, Vec<Diagnostic>> {
    if artifact.provenance.source_path.as_deref() == Some(super::evidence::CORE_MAPPING_GENERATOR)
        && !matches!(super::evidence::read_evidence(mapping), Ok(Some(_)))
    {
        return Err(vec![error(
            codes::INVALID_DOCUMENT,
            "generated mapping requires retained reviewed identity evidence".to_owned(),
            Span::pointer("/extensions"),
        )]);
    }
    match super::evidence::evidence_impacts_in(mapping, view.pool()) {
        Ok(impacted) if impacted.is_empty() => {}
        result => {
            return Err(vec![error(
                codes::INVALID_DOCUMENT,
                format!("mapping evidence requires fresh review: {result:?}"),
                Span::pointer("/extensions"),
            )]);
        }
    }
    compile_mapping(artifact, mapping, source, model)
}

/// Only entities and policies enter generated action admission, which cannot recurse into mapping compilation.
fn generated_action_base(view: &ScopedView<'_>) -> Vec<ArtifactEnvelope> {
    view.pool()
        .iter()
        .filter(|artifact| {
            matches!(
                artifact.payload,
                ArtifactPayload::Entity(_) | ArtifactPayload::Policy(_)
            )
        })
        .map(|artifact| (**artifact).clone())
        .collect()
}

/// Outer artifact-set admission runs `RED-TEAM-1` over the complete entity+policy+action pool;
/// synthetic mapping-generated observe actions carry no user HTTP access policy of their own.
fn generated_action_findings(
    compiled: &CompiledMapping,
    entities: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    crate::check_artifact_set(
        compiled.action_artifacts(),
        &crate::EntityArtifactSetContext {
            registry: &BTreeSet::new(),
            base: entities,
            tenant: None,
        },
    )
    .into_iter()
    .filter(|finding| {
        finding.is_error() && !finding.code.as_str().starts_with("red_team.admission.")
    })
    .map(|finding| {
        error(
            codes::UNENCODABLE_MEMBER,
            format!(
                "compiled action fails {}: {}",
                finding.code, finding.message
            ),
            Span::pointer(""),
        )
    })
    .collect()
}

/// Compile every ordinary candidate `mapping` artifact (without rerunning
/// inner generated-action admission) and return their combined
/// [`MappingCoverage`] entries for read-only ontology lint
/// (`NORN-MAP-001`..`NORN-MAP-003`, `NORN-SRC-003`).
#[must_use]
pub fn collect_mapping_coverage(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<MappingCoverage> {
    let views = ScopedViews::new(artifacts, base, &BTreeSet::new());
    let mut out = Vec::new();
    for artifact in artifacts {
        let Some(document) = mapping_payload(artifact) else {
            continue;
        };
        let view = views.known(artifact);
        let Ok(model) = MappingModel::of(view) else {
            continue;
        };
        let Ok(source) = resolve_source(&document, artifacts, base) else {
            continue;
        };
        if let Ok(compiled) = compile_mapping(artifact, &document, &source, &model) {
            out.extend(compiled.coverage().iter().cloned());
        }
    }
    out
}

/// The coverage rules of the ontology lint over a compiled
/// mapping: an unknown target member, or a required member neither mapped
/// nor declared a gap, refuses the mapping.
fn coverage_findings(
    artifact: &ArtifactEnvelope,
    compiled: &CompiledMapping,
    view: &ScopedView<'_>,
) -> Vec<Diagnostic> {
    let owned = |set: &[&ArtifactEnvelope]| set.iter().map(|a| (*a).clone()).collect::<Vec<_>>();
    lint_mapping_coverage_only(&LintInput {
        artifacts: &owned(view.candidates()),
        base: &owned(view.installed()),
        coverage: compiled.coverage(),
    })
    .into_iter()
    .filter(|finding| {
        finding.is_error()
            && finding.artifact_id.as_deref() == Some(artifact.artifact_id.as_str())
            && [
                lint_codes::UNMAPPED_REQUIRED_MEMBER,
                lint_codes::UNKNOWN_MAPPING_TARGET,
            ]
            .contains(&finding.code.as_str())
    })
    .collect()
}

/// The strict root of a `source_schema` artifact's payload.
fn source_payload(artifact: &ArtifactEnvelope) -> Option<SourceSchemaIr> {
    let ArtifactPayload::SourceSchema(payload) = &artifact.payload else {
        return None;
    };
    serde_json::to_value(payload.to_json_value())
        .and_then(serde_json::from_value)
        .ok()
}

/// The strict root of a `mapping` artifact's payload.
fn mapping_payload(artifact: &ArtifactEnvelope) -> Option<MappingIr> {
    let ArtifactPayload::Mapping(payload) = &artifact.payload else {
        return None;
    };
    serde_json::to_value(payload.to_json_value())
        .and_then(serde_json::from_value)
        .ok()
}

/// The bound source schema: the `source_schema` artifact of the set (or
/// else the base) at the bound id and version, whose envelope hash is the
/// bound hash.
fn resolve_source(
    mapping: &MappingIr,
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Result<SourceSchemaIr, Box<Diagnostic>> {
    let binding = &mapping.source;
    let Some(artifact) = artifacts.iter().chain(base).find(|artifact| {
        matches!(artifact.payload, ArtifactPayload::SourceSchema(_))
            && artifact.artifact_id == binding.schema_id
            && artifact.version == binding.version
    }) else {
        return Err(Box::new(error(
            codes::UNRESOLVED_SOURCE,
            format!(
                "source schema {:?} version {:?} is not a source_schema artifact of the set or the base",
                binding.schema_id, binding.version
            ),
            Span::pointer("/source"),
        )));
    };
    let actual = ArtifactRef::of(artifact).map_or_default(|reference| reference.sha256);
    if actual != binding.sha256 {
        return Err(Box::new(error(
            codes::SOURCE_HASH_MISMATCH,
            format!(
                "source schema {:?} version {:?} hashes to {actual:?}, not the bound {:?}",
                binding.schema_id, binding.version, binding.sha256
            ),
            Span::pointer("/source/sha256"),
        )));
    }
    source_payload(artifact).ok_or_else(|| {
        Box::new(error(
            codes::UNRESOLVED_SOURCE,
            format!(
                "source schema {:?} version {:?} does not decode",
                binding.schema_id, binding.version
            ),
            Span::pointer("/source"),
        ))
    })
}
