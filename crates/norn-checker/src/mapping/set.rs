//! The `source_schema` and `mapping` artifact-set check:
//! run by [`crate::check_artifact_set`] over the candidates and
//! the installed base. See the [`super`] module docs.

mod interpretation;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use norn_ir::mapping::{MappingDocument, MappingIr};
use norn_ir::source_schema::SourceSchemaIr;
use norn_ir::{ArtifactEnvelope, ArtifactKind, ArtifactPayload, PropertyTypeName};

use super::{CompiledMapping, MappingModel, check_mapping_local, codes, compile_mapping};
use crate::entity_scopes::{ScopedView, ScopedViews};
use crate::lint::mapping::codes as lint_codes;
use crate::lint::{LintInput, MappingCoverage, lint_mapping_coverage_only};
use crate::property_types::error;
use crate::receipt::ArtifactRef;
use crate::source_schema::check_source_schema;
use crate::{Diagnostic, Span};

/// `SemVer` 2.0.0 (<https://semver.org>, the suggested regular expression).
pub(super) static SEMVER: LazyLock<Option<regex_lite::Regex>> = LazyLock::new(|| {
    regex_lite::Regex::new(
        r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-(0|[1-9][0-9]*|[0-9]*[a-zA-Z-][0-9a-zA-Z-]*)(\.(0|[1-9][0-9]*|[0-9]*[a-zA-Z-][0-9a-zA-Z-]*))*)?(\+[0-9a-zA-Z-]+(\.[0-9a-zA-Z-]+)*)?$",
    )
    .ok()
});

/// The provenance key of a `mapping` artifact: `<artifactId>@<version>`.
#[must_use]
pub fn mapping_key(artifact: &ArtifactEnvelope) -> String {
    format!("{}@{}", artifact.artifact_id, artifact.version)
}

fn is_semver(version: &str) -> bool {
    SEMVER.as_ref().is_some_and(|g| g.is_match(version))
}

fn in_payload(mut f: Diagnostic, artifact: &ArtifactEnvelope) -> Diagnostic {
    if let Some(span) = f.span.as_mut() {
        span.pointer = format!("/payload{}", span.pointer);
    }
    f.artifact_id = Some(artifact.artifact_id.clone());
    f
}

fn err_ptr(code: &'static str, msg: impl Into<String>, ptr: &str) -> Diagnostic {
    error(code, msg.into(), Span::pointer(ptr))
}

fn key_findings(a: &ArtifactEnvelope) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    if a.artifact_id.contains('@') {
        let msg = format!(
            "mapping id {:?} contains '@', so its key {:?} is ambiguous",
            a.artifact_id,
            mapping_key(a)
        );
        out.push(err_ptr(codes::INVALID_KEY, msg, "/artifactId"));
    }
    if !is_semver(&a.version) {
        let msg = format!("mapping version {:?} is not a SemVer version", a.version);
        out.push(err_ptr(codes::INVALID_KEY, msg, "/version"));
    }
    for f in &mut out {
        f.artifact_id = Some(a.artifact_id.clone());
    }
    out
}

fn dependency_findings(a: &ArtifactEnvelope, mapping: &MappingIr) -> Vec<Diagnostic> {
    let mut pinned: BTreeMap<(&str, &ArtifactKind), Vec<&str>> = BTreeMap::new();
    for d in &a.dependencies {
        if d.required
            && let Some(v) = d.version.as_deref()
        {
            pinned
                .entry((d.artifact_id.as_str(), &d.kind))
                .or_default()
                .push(v);
        }
    }
    let mut out = Vec::new();
    let mut req = |id: &str, kind: &ArtifactKind, ver: Option<&str>, at: Span| {
        let ok = pinned
            .get(&(id, kind))
            .is_some_and(|vs| ver.is_none_or(|e| vs.contains(&e)));
        if !ok {
            let msg =
                format!("artifact reference {id:?} is not a required, exact-version dependency");
            out.push(in_payload(error(codes::UNDECLARED_DEPENDENCY, msg, at), a));
        }
    };
    let s = &mapping.source;
    req(
        &s.schema_id,
        &ArtifactKind::SourceSchema,
        Some(&s.version),
        Span::pointer("/source"),
    );
    let mut req_ent = |id: &str, at: Span| req(id, &ArtifactKind::Entity, None, at);
    for b in &mapping.path_mappings {
        for id in b.source_entities.iter().chain(&b.target_entities) {
            req_ent(id, Span::pointer("/pathMappings"));
        }
    }
    for (i, iface) in mapping.interfaces.iter().enumerate() {
        req_ent(iface, Span::from_segments(["interfaces", &i.to_string()]));
    }
    for (i, map) in mapping.maps.iter().enumerate() {
        let idx = i.to_string();
        for (m, id) in [
            ("entity", &map.target.entity),
            ("interface", &map.target.interface),
        ] {
            req_ent(id, Span::from_segments(["maps", idx.as_str(), "target", m]));
        }
    }
    out
}

/// Check every candidate `source_schema` and `mapping` artifact against the set and base.
#[must_use]
pub fn check_mapping_artifacts(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
) -> Vec<Diagnostic> {
    let views = ScopedViews::new(artifacts, base, &BTreeSet::new());
    check_mapping_artifacts_in(artifacts, base, registry, &views)
}

/// [`check_mapping_artifacts`] reading the shared registry-free `views` of the same set.
pub(crate) fn check_mapping_artifacts_in<'a>(
    artifacts: &'a [ArtifactEnvelope],
    base: &'a [ArtifactEnvelope],
    registry: &BTreeSet<PropertyTypeName>,
    views: &ScopedViews<'a>,
) -> Vec<Diagnostic> {
    debug_assert!(views.serves(artifacts, base, &BTreeSet::new()));
    let mut out = check_source_documents(artifacts, base);
    let mappings: Vec<_> = artifacts
        .iter()
        .filter_map(|a| mapping_payload(a).map(|m| (a, m)))
        .collect();
    if mappings.is_empty() {
        return out;
    }
    let work = crate::consistency::chase::AdmissionWork::new(100_000);
    let mut sources = SourceResolver::new(artifacts, base);
    let mut path_refused = false;
    let batch_size = crate::artifact_set::parallel::workers(mappings.len().clamp(1, 4));
    for batch in mappings.chunks(batch_size) {
        let jobs: Vec<_> = batch
            .iter()
            .map(|(a, m)| {
                let view = views.known(a);
                let model = view.mapping_model();
                let mut prefix = Vec::new();
                if let Ok(model) = model {
                    prefix.extend(missing_path_bindings(a, m, model, view));
                }
                if !path_refused {
                    let f = path_findings(a, m, view, registry, &work);
                    path_refused = has_chase_refused(&f);
                    prefix.extend(f);
                }
                prefix.extend(key_findings(a));
                prefix.extend(dependency_findings(a, m));
                let program = match (model, sources.resolve(m)) {
                    (Ok(model), Ok(src)) => compile_program(a, m, &src, model, view)
                        .map(|c| (c, generated_action_base(view))),
                    (Err(mf), _) => {
                        let mut f = check_mapping_local(m);
                        f.extend(mf.iter().cloned());
                        Err(f)
                    }
                    (Ok(_), Err(err)) => {
                        let mut f = check_mapping_local(m);
                        f.push(*err);
                        Err(f)
                    }
                };
                (prefix, program)
            })
            .collect();
        let checked = crate::artifact_set::parallel::ordered_map(&jobs, |(_, p)| {
            p.as_ref()
                .map(|(c, e)| generated_action_findings(c, e))
                .ok()
        });
        for (((a, _), (prefix, program)), checked) in batch.iter().zip(jobs).zip(checked) {
            out.extend(prefix);
            let findings = match program {
                Ok((c, _)) => match checked.unwrap_or_default() {
                    errs if errs.is_empty() => coverage_findings(a, &c, views.known(a)),
                    errs => errs,
                },
                Err(f) => f,
            };
            out.extend(findings.into_iter().map(|f| in_payload(f, a)));
        }
    }
    out
}

fn check_source_documents(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    let mut base_idx = None;
    for a in artifacts {
        if a.kind() == ArtifactKind::Mapping
            && let Ok(MappingDocument::LawInterpretation(doc)) =
                serde_json::to_value(a.payload.to_json_value())
                    .and_then(serde_json::from_value::<MappingDocument>)
        {
            let idx = base_idx.get_or_insert_with(|| interpretation::index_artifacts(base));
            interpretation::check_interpretation(a, &doc, base, idx, &mut out);
            out.extend(key_findings(a));
            let msg = "law interpretations require member conformance and preservation obligations";
            out.push(in_payload(
                err_ptr("mapping.interpretation.unsupported", msg, "/role"),
                a,
            ));
        }
        if let Some(doc) = source_payload(a) {
            out.extend(
                check_source_schema(&doc)
                    .into_iter()
                    .map(|f| in_payload(f, a)),
            );
        }
    }
    out
}

fn has_chase_refused(findings: &[Diagnostic]) -> bool {
    findings
        .iter()
        .any(|d| d.code == crate::consistency::codes::CHASE_REFUSED)
}

fn binding_covers(
    bindings: &[(&norn_ir::mapping::PathMappingBinding, BTreeSet<&str>)],
    entity: &str,
    name: &str,
    owners: &BTreeSet<&str>,
) -> bool {
    bindings.iter().any(|(b, ts)| {
        ts.contains(entity) && b.mapping.objects.contains_key(name) && owners.is_subset(ts)
    })
}

fn set_has_str(set: &BTreeSet<&str>, value: &str) -> bool {
    set.contains(value)
}

fn missing_path_bindings(
    a: &ArtifactEnvelope,
    mapping: &MappingIr,
    model: &MappingModel,
    view: &ScopedView<'_>,
) -> Vec<Diagnostic> {
    let decls: Vec<_> = view
        .pool()
        .iter()
        .copied()
        .filter_map(crate::consistency::path_equation_declaration)
        .filter_map(|(decl, owner, value)| {
            let eqs: Vec<norn_ir::entity::PathEquation> =
                serde_json::from_value(serde_json::to_value(value).ok()?).ok()?;
            (!eqs.is_empty()).then_some((decl.artifact_id.as_str(), owner, eqs))
        })
        .collect();
    if decls.is_empty() {
        return Vec::new();
    }
    let bindings: Vec<_> = mapping
        .path_mappings
        .iter()
        .map(|b| {
            (
                b,
                b.target_entities
                    .iter()
                    .map(String::as_str)
                    .collect::<BTreeSet<_>>(),
            )
        })
        .collect();
    let mut out = Vec::new();
    for (i, map) in mapping.maps.iter().enumerate() {
        let Some(name) = model.object_types.get(&map.target.entity) else {
            continue;
        };
        let Some(target) = model.types.get(name.as_str()) else {
            continue;
        };
        let lineage: BTreeSet<&str> = target
            .lineage
            .iter()
            .map(norn_ir::ObjectTypeName::as_str)
            .collect();
        let (mut eqs, mut owners) = (Vec::new(), BTreeSet::new());
        for (decl_id, owner, declared) in &decls {
            if set_has_str(&lineage, owner.as_str()) {
                owners.insert(*decl_id);
                eqs.extend(declared.iter().map(|e| e.id.as_str()));
            }
        }
        let covered = binding_covers(&bindings, &map.target.entity, name.as_str(), &owners);
        if !eqs.is_empty() && !covered {
            let msg = format!(
                "missing path-equation binding for {} (equation {})",
                map.target.entity,
                eqs.join(", ")
            );
            let idx = i.to_string();
            let span = Span::from_segments(["maps", idx.as_str(), "target", "entity"]);
            out.push(in_payload(
                error("consistency.path_mapping.missing_binding", msg, span),
                a,
            ));
        }
    }
    out
}

fn resolve_path_entities(
    ids: &[String],
    dep_ver: &BTreeMap<&str, Option<&str>>,
    pool: &BTreeMap<&str, Vec<&ArtifactEnvelope>>,
    work: &crate::consistency::chase::AdmissionWork,
) -> Result<Vec<ArtifactEnvelope>, Vec<Diagnostic>> {
    use crate::consistency::{PATH_MAPPING_INVALID, codes::CHASE_REFUSED};
    ids.iter()
        .map(|id| {
            let want = dep_ver.get(id.as_str()).copied().flatten();
            let entity = pool
                .get(id.as_str())
                .and_then(|l| l.iter().find(|a| want.is_none_or(|v| a.version == v)))
                .ok_or_else(|| {
                    vec![err_ptr(
                        PATH_MAPPING_INVALID,
                        format!("unresolved path catalog entity {id:?}"),
                        "/pathMappings",
                    )]
                })?;
            norn_canonical::meter_json_verbatim(work, entity).map_err(|c| {
                let msg = format!("path catalog metering refused: {c}; consistency is unknown");
                vec![err_ptr(CHASE_REFUSED, msg, "/pathMappings")]
            })?;
            Ok((**entity).clone())
        })
        .collect()
}

fn path_findings(
    a: &ArtifactEnvelope,
    mapping: &MappingIr,
    view: &ScopedView<'_>,
    registry: &BTreeSet<PropertyTypeName>,
    work: &crate::consistency::chase::AdmissionWork,
) -> Vec<Diagnostic> {
    use crate::consistency::{ChaseBudget, path_mapping::admit_with_work};
    if mapping.path_mappings.is_empty() {
        return Vec::new();
    }
    let mapping_pin = path_pin(a);
    let mut dep_ver: BTreeMap<&str, Option<&str>> = BTreeMap::new();
    for d in &a.dependencies {
        if d.kind == ArtifactKind::Entity {
            dep_ver
                .entry(d.artifact_id.as_str())
                .or_insert(d.version.as_deref());
        }
    }
    let mut pool: BTreeMap<&str, Vec<&ArtifactEnvelope>> = BTreeMap::new();
    for &env in view.pool() {
        if matches!(env.payload, ArtifactPayload::Entity(_)) {
            pool.entry(env.artifact_id.as_str()).or_default().push(env);
        }
    }
    let mut out = Vec::new();
    for (i, b) in mapping.path_mappings.iter().enumerate() {
        let idx = i.to_string();
        let locate = |mut d: Diagnostic| {
            d.span = Some(Span::from_segments(["pathMappings", idx.as_str()]));
            in_payload(d, a)
        };
        let res = (|| {
            let src = resolve_path_entities(&b.source_entities, &dep_ver, &pool, work)?;
            let dst = resolve_path_entities(&b.target_entities, &dep_ver, &pool, work)?;
            let ev = admit_with_work(
                &src,
                &dst,
                &b.mapping,
                registry,
                ChaseBudget::default(),
                work,
            )?;
            let mut pins: Vec<_> = src
                .iter()
                .chain(&dst)
                .map(path_pin)
                .collect::<Result<_, _>>()?;
            pins.push(mapping_pin.clone()?);
            let mut diags = ev.coverage;
            let msg = format!(
                "{}; obligations={}; inputs={pins:?}",
                ev.evidence.as_str(),
                ev.obligations
            );
            diags.push(crate::consistency::finding(
                "consistency.path_mapping.preserved",
                crate::DiagnosticSeverity::Info,
                msg,
                None,
            ));
            Ok::<_, Vec<Diagnostic>>(diags)
        })();
        match res {
            Ok(f) => out.extend(f.into_iter().map(locate)),
            Err(f) => {
                let exhausted = has_chase_refused(&f);
                out.extend(f.into_iter().map(|mut d| {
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

fn path_pin(a: &ArtifactEnvelope) -> Result<ArtifactRef, Vec<Diagnostic>> {
    ArtifactRef::of(a).map_err(|_error| {
        vec![err_ptr(
            crate::consistency::PATH_MAPPING_INVALID,
            "cannot hash path inputs",
            "/pathMappings",
        )]
    })
}

/// Compile the candidate `mapping` artifact `mapping` against the set and base.
///
/// # Errors
/// The model, source-binding, and mapping findings.
pub fn compile_mapping_artifact(
    mapping: &ArtifactEnvelope,
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Result<CompiledMapping, Vec<Diagnostic>> {
    let loc = |fs: Vec<Diagnostic>| {
        fs.into_iter()
            .map(|f| in_payload(f, mapping))
            .collect::<Vec<_>>()
    };
    let Some(doc) = mapping_payload(mapping) else {
        return Err(loc(vec![err_ptr(
            codes::INVALID_DOCUMENT,
            "the payload is not a MappingIR document",
            "",
        )]));
    };
    let view = ScopedView::of(mapping, artifacts, base, &BTreeSet::new());
    let model = MappingModel::of(&view).map_err(loc)?;
    let source = SourceResolver::new(artifacts, base)
        .resolve(&doc)
        .map_err(|f| loc(vec![*f]))?;
    let compiled = compile_program(mapping, &doc, &source, &model, &view).map_err(loc)?;
    let errs = generated_action_findings(&compiled, &generated_action_base(&view));
    if errs.is_empty() {
        Ok(compiled)
    } else {
        Err(loc(errs))
    }
}

fn compile_program(
    a: &ArtifactEnvelope,
    mapping: &MappingIr,
    source: &SourceSchemaIr,
    model: &MappingModel,
    view: &ScopedView<'_>,
) -> Result<CompiledMapping, Vec<Diagnostic>> {
    if a.provenance.source_path.as_deref() == Some(super::evidence::CORE_MAPPING_GENERATOR)
        && !matches!(super::evidence::read_evidence(mapping), Ok(Some(_)))
    {
        return Err(vec![err_ptr(
            codes::INVALID_DOCUMENT,
            "generated mapping requires retained reviewed identity evidence",
            "/extensions",
        )]);
    }
    match super::evidence::evidence_impacts_in(mapping, view.pool()) {
        Ok(impacted) if impacted.is_empty() => compile_mapping(a, mapping, source, model),
        res => Err(vec![err_ptr(
            codes::INVALID_DOCUMENT,
            format!("mapping evidence requires fresh review: {res:?}"),
            "/extensions",
        )]),
    }
}

fn generated_action_base(view: &ScopedView<'_>) -> Vec<ArtifactEnvelope> {
    view.pool()
        .iter()
        .filter(|a| {
            matches!(
                a.payload,
                ArtifactPayload::Entity(_) | ArtifactPayload::Policy(_)
            )
        })
        .map(|a| (**a).clone())
        .collect()
}

fn generated_action_findings(
    compiled: &CompiledMapping,
    entities: &[ArtifactEnvelope],
) -> Vec<Diagnostic> {
    let ctx = crate::EntityArtifactSetContext {
        registry: &BTreeSet::new(),
        base: entities,
        tenant: None,
    };
    crate::check_artifact_set(compiled.action_artifacts(), &ctx)
        .into_iter()
        .filter(|f| f.is_error() && !f.code.as_str().starts_with("red_team.admission."))
        .map(|f| {
            err_ptr(
                codes::UNENCODABLE_MEMBER,
                format!("compiled action fails {}: {}", f.code, f.message),
                "",
            )
        })
        .collect()
}

/// Compile every ordinary candidate `mapping` artifact and return their combined [`MappingCoverage`].
#[must_use]
pub fn collect_mapping_coverage(
    artifacts: &[ArtifactEnvelope],
    base: &[ArtifactEnvelope],
) -> Vec<MappingCoverage> {
    let views = ScopedViews::new(artifacts, base, &BTreeSet::new());
    let mut sources = SourceResolver::new(artifacts, base);
    let mut out = Vec::new();
    for a in artifacts {
        let Some(doc) = mapping_payload(a) else {
            continue;
        };
        let Ok(model) = MappingModel::of(views.known(a)) else {
            continue;
        };
        let Ok(src) = sources.resolve(&doc) else {
            continue;
        };
        if let Ok(c) = compile_mapping(a, &doc, &src, &model) {
            out.extend(c.coverage().iter().cloned());
        }
    }
    out
}

fn coverage_findings(
    a: &ArtifactEnvelope,
    compiled: &CompiledMapping,
    view: &ScopedView<'_>,
) -> Vec<Diagnostic> {
    let owned = |s: &[&ArtifactEnvelope]| s.iter().map(|e| (*e).clone()).collect::<Vec<_>>();
    let input = LintInput {
        artifacts: &owned(view.candidates()),
        base: &owned(view.installed()),
        coverage: compiled.coverage(),
    };
    lint_mapping_coverage_only(&input)
        .into_iter()
        .filter(|f| {
            f.is_error()
                && f.artifact_id.as_deref() == Some(a.artifact_id.as_str())
                && [
                    lint_codes::UNMAPPED_REQUIRED_MEMBER,
                    lint_codes::UNKNOWN_MAPPING_TARGET,
                ]
                .contains(&f.code.as_str())
        })
        .collect()
}

fn source_payload(a: &ArtifactEnvelope) -> Option<SourceSchemaIr> {
    let ArtifactPayload::SourceSchema(p) = &a.payload else {
        return None;
    };
    serde_json::to_value(p.to_json_value())
        .and_then(serde_json::from_value)
        .ok()
}

fn mapping_payload(a: &ArtifactEnvelope) -> Option<MappingIr> {
    let ArtifactPayload::Mapping(p) = &a.payload else {
        return None;
    };
    serde_json::to_value(p.to_json_value())
        .and_then(serde_json::from_value)
        .ok()
}

struct SourceResolver<'a> {
    by_key: BTreeMap<(&'a str, &'a str), &'a ArtifactEnvelope>,
    cache: BTreeMap<(&'a str, &'a str), (String, Option<SourceSchemaIr>)>,
}

impl<'a> SourceResolver<'a> {
    fn new(artifacts: &'a [ArtifactEnvelope], base: &'a [ArtifactEnvelope]) -> Self {
        let mut by_key = BTreeMap::new();
        for a in artifacts.iter().chain(base) {
            if matches!(a.payload, ArtifactPayload::SourceSchema(_)) {
                by_key
                    .entry((a.artifact_id.as_str(), a.version.as_str()))
                    .or_insert(a);
            }
        }
        Self {
            by_key,
            cache: BTreeMap::new(),
        }
    }

    fn resolve(&mut self, mapping: &MappingIr) -> Result<SourceSchemaIr, Box<Diagnostic>> {
        let b = &mapping.source;
        let Some(&a) = self.by_key.get(&(b.schema_id.as_str(), b.version.as_str())) else {
            let msg = format!(
                "source schema {:?} version {:?} is not a source_schema artifact of the set or the base",
                b.schema_id, b.version
            );
            return Err(Box::new(err_ptr(codes::UNRESOLVED_SOURCE, msg, "/source")));
        };
        let key = (a.artifact_id.as_str(), a.version.as_str());
        let (actual, parsed) = self.cache.entry(key).or_insert_with(|| {
            (
                ArtifactRef::of(a).map_or_default(|r| r.sha256),
                source_payload(a),
            )
        });
        if *actual != b.sha256 {
            let msg = format!(
                "source schema {:?} version {:?} hashes to {actual:?}, not the bound {:?}",
                b.schema_id, b.version, b.sha256
            );
            return Err(Box::new(err_ptr(
                codes::SOURCE_HASH_MISMATCH,
                msg,
                "/source/sha256",
            )));
        }
        parsed.clone().ok_or_else(|| {
            let msg = format!(
                "source schema {:?} version {:?} does not decode",
                b.schema_id, b.version
            );
            Box::new(err_ptr(codes::UNRESOLVED_SOURCE, msg, "/source"))
        })
    }
}
