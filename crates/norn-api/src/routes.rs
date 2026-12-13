//! Authorized definition reads shared by transport adapters.

use http::StatusCode;
use norn_cell::{InstalledDefinitionSet, engine::SqlEngine};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use utoipa::{IntoParams, ToSchema};

use std::collections::BTreeMap;

use crate::{
    host::DevHost,
    object_query::ObjectQueryParams,
    object_routes::{ObjectAccess, get_object_query_within},
    objects::NornQueryTotal,
    refusal::Refusal,
    scope::{CellScope, ScopeQuery},
};
use norn_ir::{ResourceLimitProfile, RuntimeValue};

/// Explicit scope and optional retained definition version.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct DefinitionsQuery {
    /// Required organization.
    #[param(required = true, nullable = false)]
    pub org_id: Option<String>,
    /// Required environment.
    #[param(required = true, nullable = false)]
    pub environment_id: Option<String>,
    /// A retained revision; absent selects the active one.
    #[param(nullable = false)]
    pub version: Option<u64>,
}

/// An admitted document; source and receipt travel as exact JSON text.
#[derive(Debug, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
#[schema(as = NornDefinitionsCatalog)]
pub struct DefsResponse {
    /// Always `true`.
    #[schema(schema_with = always_true_schema)]
    pub admitted: bool,
    /// Retained definition revision.
    pub version: u64,
    /// Editor sidecar revision.
    pub layout_revision: u64,
    /// Editor sidecar.
    #[schema(schema_with = layout_schema)]
    pub layout: norn_ir::LayoutSidecar,
    /// Always null.
    #[schema(required = true, schema_with = layout_diagnostics_schema)]
    pub layout_diagnostics: Option<serde_json::Value>,
    /// Original checker receipt, without host reinterpretation.
    #[schema(schema_with = receipt_schema)]
    pub receipt: Box<RawValue>,
    /// Original receipt digest.
    pub receipt_sha256: String,
    /// Always null.
    #[schema(required = true, schema_with = diagnostics_schema)]
    pub diagnostics: Option<serde_json::Value>,
    /// Selected registry releases.
    pub registry: Vec<String>,
    /// Read-only base artifact identities.
    pub base_artifact_ids: Vec<String>,
    /// Admitted semantic documents, preserving exact numeric values.
    #[schema(schema_with = artifacts_schema)]
    pub artifacts: Vec<Box<RawValue>>,
    /// Studio's built-in pages this host serves for ids `artifacts` does not hold
    /// (`builtin_pages`): in no revision and no receipt, admitted by both checker rings when the
    /// host was built. A definition the workspace installed with a built-in's id replaces it.
    pub builtins: Vec<crate::builtin_pages::BuiltinDefinition>,
    /// Live record counts by object type, under the caller's own visibility:
    /// each is the total `GET /v1/objects/{type}` reports on its first page,
    /// through the same gates, counted to at most 500 visible records
    /// (`approximate`, and the count 500, past it). A type the caller may not
    /// list has no entry, never a zero.
    pub object_counts: BTreeMap<String, NornQueryTotal>,
}

/// Visible records the catalog counts per object type at most; past it the
/// count is this bound, as a lower bound.
pub const CATALOG_COUNT_BOUND: usize = 500;

fn layout_schema() -> utoipa::openapi::Ref {
    utoipa::openapi::Ref::from_schema_name("LayoutSidecar")
}

fn always_true_schema() -> utoipa::openapi::schema::Object {
    utoipa::openapi::schema::ObjectBuilder::new()
        .schema_type(utoipa::openapi::schema::SchemaType::Type(
            utoipa::openapi::Type::Boolean,
        ))
        .enum_values(Some([true]))
        .description(Some(
            "Always `true`: this route serves only an admitted revision. The member is kept \
             because readers of this route already rely on its shape.",
        ))
        .build()
}

fn always_null(description: &str) -> utoipa::openapi::schema::Object {
    utoipa::openapi::schema::ObjectBuilder::new()
        .schema_type(utoipa::openapi::schema::SchemaType::Type(
            utoipa::openapi::Type::Null,
        ))
        .description(Some(description))
        .build()
}

fn layout_diagnostics_schema() -> utoipa::openapi::schema::Object {
    always_null(
        "Always null: layout diagnostics are not retained with a revision, and this read does \
         not re-run the checker. Kept for the shape readers already rely on; `null` is frozen, \
         so real diagnostics would arrive as a new member.",
    )
}

fn diagnostics_schema() -> utoipa::openapi::schema::Object {
    always_null(
        "Always null: finding text is not retained with a revision; `receipt` carries the \
         admission's digest. Kept for the shape readers already rely on; `null` is frozen, so \
         real diagnostics would arrive as a new member.",
    )
}

fn receipt_schema() -> utoipa::openapi::schema::Object {
    crate::objects::free_form(
        "The original checker receipt, without host reinterpretation.",
        false,
    )
}

fn artifacts_schema() -> utoipa::openapi::schema::Array {
    utoipa::openapi::schema::ArrayBuilder::new()
        .items(crate::objects::free_form(
            "One admitted artifact, preserving exact numeric values.",
            false,
        ))
        .description(Some(
            "Every admitted artifact of the revision, in one unpaged array: references between \
             artifacts resolve only against the whole set, so the set is not split. Its size is \
             the installed set's; this read applies no count bound of its own.",
        ))
        .build()
}

/// Acquire a definition read epoch after verifying `ReadDefinitions` authority
/// and scope admission.
pub(crate) fn admit_definition_read<'h, E: SqlEngine>(
    host: &'h DevHost<E>,
    org_id: Option<&str>,
    environment_id: Option<&str>,
    actor: Option<&str>,
) -> Result<std::sync::RwLockReadGuard<'h, ()>, Refusal> {
    let epoch = host.definition_read();
    let authorized = host.authorizer.authorize(&crate::authz::AccessRequest {
        scope: host.scope(),
        actor,
        operation: crate::authz::Operation::ReadDefinitions,
    });
    let scoped = host.scope().admit(org_id, environment_id);
    if authorized.is_err() || scoped.is_err() {
        return Err(crate::authz::read_denied());
    }
    epoch
}

/// Read under one definition epoch; scope and authorization precede store access.
///
/// # Errors
/// Missing/mismatched scope, denied actor, absent version or host failure.
#[utoipa::path(get, path = "/v1/definitions", operation_id = "get_definitions_catalog", params(DefinitionsQuery), responses((status = 200, description = "The admitted definitions at the active or requested revision.", body = DefsResponse), (status = 400, description = "The request was refused as invalid (`request.invalid`): an unknown or repeated query parameter, a query over the host bound, or a version that does not parse.", body = Refusal), (status = 403, description = "The request was refused: a missing or foreign scope, or denied authority, with the same document whatever the reason.", body = Refusal), (status = 404, description = "The request was refused (`defs.version_not_found`): the requested version was never installed, or no version was asked for and nothing is installed yet.", body = Refusal), (status = 409, description = "The request was refused (`defs.receipt_context_unavailable`): this host cannot resolve the retained admission context (the receipt's external base, limit profile or checker version).", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal)))]
pub fn get_defs<E: SqlEngine>(
    host: &DevHost<E>,
    query: &DefinitionsQuery,
    actor: Option<&str>,
) -> Result<DefsResponse, Refusal> {
    let _epoch = admit_definition_read(
        host,
        query.org_id.as_deref(),
        query.environment_id.as_deref(),
        actor,
    )?;
    let installed = host
        .cell()?
        .owner()
        .read()
        .installed_definitions(query.version)
        .map_err(Refusal::host)?
        .ok_or_else(|| {
            Refusal::new(
                StatusCode::NOT_FOUND,
                "defs.version_not_found",
                "no such definitions version",
                "the requested version has never been installed",
            )
        })?;
    defs_response(installed, host.scope())
}

/// [`get_defs`] with each object type's record count for this caller
/// ([`object_counts`]), as `GET /v1/definitions` serves it.
///
/// # Errors
/// As [`get_defs`]; counting never refuses the catalog.
pub fn get_defs_counted<E: SqlEngine>(
    host: &DevHost<E>,
    query: &DefinitionsQuery,
    actor: Option<&str>,
    access: &dyn ObjectAccess,
) -> Result<DefsResponse, Refusal> {
    let mut response = get_defs(host, query, actor)?;
    let scope = ScopeQuery {
        org_id: query.org_id.clone(),
        environment_id: query.environment_id.clone(),
    };
    response.object_counts = object_counts(host, &scope, actor, access, CATALOG_COUNT_BOUND);
    Ok(response)
}

/// Every object type's first-page total from `GET /v1/objects/{type}` for
/// this caller, under a visible-record bound of `bound`: the list's own read,
/// so the same collection and row gates decide it, and rows the caller may
/// not see are never counted. A type whose list refuses (no Population on
/// the collection, a foreign scope, an anonymous caller, a commit during the
/// scan) has no entry. Past `bound` the count is `bound`, approximate.
#[must_use]
pub fn object_counts<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    access: &dyn ObjectAccess,
    bound: usize,
) -> BTreeMap<String, NornQueryTotal> {
    let types: Vec<String> = match host.cell() {
        Ok(cell) => cell
            .owner()
            .read()
            .model()
            .object_types()
            .map(|object| object.name.as_str().to_owned())
            .collect(),
        Err(_unavailable) => return BTreeMap::new(),
    };
    let first_page = ObjectQueryParams {
        limit: Some("1".into()),
        ..ObjectQueryParams::default()
    };
    let limit = u64::try_from(bound).unwrap_or(u64::MAX);
    types
        .into_iter()
        .filter_map(|object_type| {
            let page = get_object_query_within(
                host,
                (scope, actor),
                &object_type,
                &first_page,
                access,
                bound,
            )
            .ok()?;
            let total = page.total?;
            let total = NornQueryTotal {
                count: if total.approximate {
                    total.count.min(limit)
                } else {
                    total.count
                },
                approximate: total.approximate,
            };
            Some((object_type, total))
        })
        .collect()
}

fn defs_response(set: InstalledDefinitionSet, scope: &CellScope) -> Result<DefsResponse, Refusal> {
    let base_artifact_ids = verify_retained(&set, scope)?;
    let receipt = set
        .admission_receipt
        .ok_or_else(|| Refusal::host("missing receipt"))?;
    let artifacts: Vec<Box<RawValue>> =
        serde_json::from_str(&set.canonical_set).map_err(Refusal::host)?;
    let builtins = crate::builtin_pages::served(&artifacts).map_err(Refusal::host)?;
    Ok(DefsResponse {
        admitted: true,
        version: set.version,
        layout_revision: set.layout_revision,
        layout: set
            .layout
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(Refusal::host)?
            .unwrap_or_default(),
        layout_diagnostics: None,
        receipt: RawValue::from_string(receipt).map_err(Refusal::host)?,
        receipt_sha256: set.receipt_sha256,
        diagnostics: None,
        registry: set.registry,
        base_artifact_ids,
        artifacts,
        builtins,
        object_counts: BTreeMap::new(),
    })
}

/// Verify the retained set against its receipt. A receipt's base must be
/// retained in the same set: it is verified there, never resolved from a
/// release pin. Returns the base artifact ids.
pub(crate) fn verify_retained(
    installed: &InstalledDefinitionSet,
    scope: &CellScope,
) -> Result<Vec<String>, Refusal> {
    retained_receipt(installed, scope).map(|retained| retained.base_ids)
}

/// [`verify_retained`], then the set must pass current scoped admission under
/// that receipt, and every executable definition of either receipt partition
/// its current scoped checks, before it supplies executable actions: a
/// historical receipt attests what was admitted, not that today's checks
/// still admit it.
pub(crate) fn admit_retained(
    installed: &InstalledDefinitionSet,
    scope: &CellScope,
) -> Result<(), Refusal> {
    let retained = retained_receipt(installed, scope)?;
    let sources = norn_checker::ReceiptSources::new(&retained.candidates, &retained.base)
        .map_err(Refusal::host)?;
    let decode = |sources: &[RuntimeValue]| {
        sources
            .iter()
            .map(norn_ir::runtime::decode)
            .collect::<Result<Vec<norn_ir::ArtifactEnvelope>, _>>()
            .map_err(Refusal::host)
    };
    let base = decode(&retained.base)?;
    let context = norn_checker::EntityArtifactSetContext {
        registry: &std::collections::BTreeSet::new(),
        base: &base,
        tenant: None,
    };
    let limits = ResourceLimitProfile::norn_limits_v1();
    let checked = norn_ui_checker::check_artifact_set_with_verified_receipt(
        &sources,
        &context,
        &limits,
        &retained.version,
    )
    .map_err(Refusal::host)?;
    let executable = [decode(&retained.candidates)?, base].concat();
    if checked
        .diagnostics
        .iter()
        .any(norn_checker::Diagnostic::is_error)
        || !norn_checker::entity_scopes::check_executables(&executable).is_empty()
    {
        return Err(Refusal::host(
            "the retained definitions no longer pass scoped admission",
        ));
    }
    Ok(())
}

struct Retained {
    base_ids: Vec<String>,
    candidates: Vec<RuntimeValue>,
    base: Vec<RuntimeValue>,
    version: norn_checker::ReceiptVersion,
}

fn retained_receipt(
    installed: &InstalledDefinitionSet,
    scope: &CellScope,
) -> Result<Retained, Refusal> {
    let receipt = installed
        .admission_receipt
        .as_deref()
        .ok_or_else(|| Refusal::host("missing receipt"))?;
    let digest = norn_checker::admission_receipt_sha256(receipt).map_err(Refusal::host)?;
    if digest != installed.receipt_sha256 {
        return Err(Refusal::host("retained receipt digest mismatch"));
    }
    let retained: serde_json::Value = serde_json::from_str(receipt).map_err(Refusal::host)?;
    let limits = ResourceLimitProfile::norn_limits_v1();
    let profile =
        serde_json::to_value(limits.reference().map_err(Refusal::host)?).map_err(Refusal::host)?;
    let base_refs = retained
        .pointer("/artifactSet/base")
        .and_then(serde_json::Value::as_array)
        .map_or_else(Vec::new, |base| {
            base.iter()
                .map(|entry| {
                    let text = |key| entry.get(key).and_then(serde_json::Value::as_str);
                    (text("artifactId"), text("version"))
                })
                .collect()
        });
    if retained.get("limitProfile") != Some(&profile) {
        return Err(context_unavailable());
    }
    let RuntimeValue::Array(sources) =
        RuntimeValue::from_json_text(&installed.canonical_set).map_err(Refusal::host)?
    else {
        return Err(Refusal::host(
            "retained definitions must be an artifact array",
        ));
    };
    let (mut candidates, mut base, mut base_ids) = (Vec::new(), Vec::new(), Vec::new());
    for source in sources {
        let artifact: norn_ir::ArtifactEnvelope =
            norn_ir::runtime::decode(&source).map_err(Refusal::host)?;
        if norn_checker::scope_conflict(&scope.as_scope_ref(), &artifact.scope).is_some() {
            return Err(Refusal::host("retained artifact outside cell scope"));
        }
        let identity = (
            Some(artifact.artifact_id.as_str()),
            Some(artifact.version.as_str()),
        );
        if base_refs.contains(&identity) {
            base_ids.push(artifact.artifact_id);
            base.push(source);
        } else {
            candidates.push(source);
        }
    }
    if base.len() != base_refs.len() {
        return Err(context_unavailable());
    }
    norn_checker::receipt::verify_admission_receipt_sources(
        receipt,
        &installed.receipt_sha256,
        &candidates,
        &base,
        &limits,
    )
    .map(|version| Retained {
        base_ids,
        candidates,
        base,
        version,
    })
    .map_err(|error| {
        if matches!(
            &error,
            norn_checker::ReceiptError::UnsupportedReceiptVersion { .. }
        ) {
            context_unavailable()
        } else {
            Refusal::host(error)
        }
    })
}
fn context_unavailable() -> Refusal {
    Refusal::new(
        http::StatusCode::CONFLICT,
        "defs.receipt_context_unavailable",
        "the retained admission context is unavailable",
        "this host cannot resolve the receipt's external base, limit profile or checker version",
    )
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[allow(clippy::unwrap_used, reason = "authorized read correspondence")]
mod tests {
    use super::*;
    use crate::{
        authz::{AccessRequest, Authorizer},
        scope::CellScope,
    };
    use norn_cell::{HostStore, InstalledDefinitionInput, Model, engine::NativeEngine};
    use norn_checker::{EntityArtifactSetContext, ReceiptSources};
    use norn_ir::ResourceLimitProfile;
    use norn_ui_checker::check_artifact_set_with_receipt;
    use std::collections::BTreeSet;

    const SOURCE: &str = include_str!("../../../fixtures/ir/retail-reorder-routing.rule.json");
    fn host() -> DevHost<NativeEngine> {
        host_with(&[SOURCE])
    }
    fn host_with(texts: &[&str]) -> DevHost<NativeEngine> {
        let scope: CellScope = serde_json::from_str(DEMO_SCOPE).unwrap();
        let empty = BTreeSet::new();
        let ctx = EntityArtifactSetContext {
            registry: &empty,
            base: &[],
            tenant: None,
        };
        let srcs: Vec<_> = texts
            .iter()
            .map(|t| RuntimeValue::from_json_text(t).unwrap())
            .collect();
        let rs = ReceiptSources::new(&srcs, &[]).unwrap();
        let lim = ResourceLimitProfile::norn_limits_v1();
        let chk = check_artifact_set_with_receipt(&rs, &ctx, &lim).unwrap();
        assert!(chk.receipt.admitted);
        let rcpt = String::from_utf8(chk.receipt.canonical_json().unwrap()).unwrap();
        let input = InstalledDefinitionInput {
            canonical_set: format!("[{}]", texts.join(",")),
            registry: vec!["synthetic.library@1.0.0".into()],
            receipt_sha256: chk.receipt.content_sha256().unwrap(),
            admission_receipt: Some(rcpt),
            readmission: None,
            diff: serde_json::json!({}),
            installed_at: 1,
            layout: None,
        };
        let eng = NativeEngine::open_in_memory().unwrap();
        let m = Model::from_definitions(&[], &[]).unwrap();
        let store = HostStore::provision_definitions(eng, m, &input, &scope.key()).unwrap();
        DevHost::from_store(store, scope, |c| c.payload.clone()).unwrap()
    }
    fn installed(host: &DevHost<NativeEngine>) -> InstalledDefinitionSet {
        host.active_definitions().unwrap().unwrap()
    }
    const DEMO_SCOPE: &str = r#"{"orgId":"org_demo","environmentId":"dev"}"#;
    fn query() -> DefinitionsQuery {
        serde_json::from_str(DEMO_SCOPE).unwrap()
    }
    struct Fixture;
    impl Authorizer for Fixture {
        fn authorize(&self, req: &AccessRequest<'_>) -> Result<(), Refusal> {
            if req.actor == Some("reviewer@demo") {
                Ok(())
            } else {
                crate::authz::DenyAll.authorize(req)
            }
        }
    }
    #[test]
    fn oracle_definition_reads_match_scope_and_actor_policy() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        struct Counting(Arc<AtomicUsize>);
        impl Authorizer for Counting {
            fn authorize(&self, req: &AccessRequest<'_>) -> Result<(), Refusal> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Fixture.authorize(req)
            }
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let denied = host();
        let scoped = host().with_authorizer(Counting(Arc::clone(&calls)));
        let baseline = get_defs(&denied, &query(), None).unwrap_err();
        assert_eq!(
            (baseline.status, baseline.code.as_str()),
            (403, "authz.denied")
        );
        let opaque = serde_json::to_string(&baseline).unwrap();
        let mut expected_calls = 0_usize;
        for (configured, service) in [(false, &denied), (true, &scoped)] {
            for actor in [None, Some("clerk@demo"), Some("reviewer@demo")] {
                for org in [None, Some("foreign"), Some("org_demo")] {
                    for env in [None, Some("foreign"), Some("dev")] {
                        for version in [None, Some(999)] {
                            let req = DefinitionsQuery {
                                org_id: org.map(str::to_owned),
                                environment_id: env.map(str::to_owned),
                                version,
                            };
                            let allowed = configured
                                && actor == Some("reviewer@demo")
                                && org == Some("org_demo")
                                && env == Some("dev");
                            let response = get_defs(service, &req, actor);
                            expected_calls = expected_calls.saturating_add(usize::from(configured));
                            assert_eq!(calls.load(Ordering::Relaxed), expected_calls);
                            assert_eq!(response.is_ok(), allowed && version.is_none());
                            if let Err(err) = response {
                                let wire = serde_json::to_string(&err).unwrap();
                                if allowed {
                                    assert_eq!(err.status, 404);
                                } else {
                                    assert_eq!(err.status, 403);
                                    assert_eq!(wire, opaque);
                                }
                                assert!(
                                    !wire.contains(&service.scope().org_id)
                                        && !wire.contains(&service.scope().environment_id)
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    #[test]
    fn oracle_a_workspace_without_studio_definitions_is_served_the_record_page() {
        use crate::builtin_pages::{PAGES, RECORD_PAGE_ID};
        let host = host().with_authorizer(Fixture);
        let served = get_defs(&host, &query(), Some("reviewer@demo")).unwrap();
        assert_eq!(served.artifacts.len(), 1);
        let [page] = served.builtins.as_slice() else {
            panic!("expected one built-in page, got {}", served.builtins.len());
        };
        let env: serde_json::Value = serde_json::from_str(page.artifact.get()).unwrap();
        assert_eq!(env["artifactId"], RECORD_PAGE_ID);
        assert_eq!(env["kind"], "widget");
        let txt = include_str!("../../../registry/studio/artifacts/norn.studio.record.widget.json");
        let exp: serde_json::Value = serde_json::from_str(txt).unwrap();
        assert_eq!(env, exp);
        assert_eq!(page.sha256, crate::uploads::sha256_hex(txt.as_bytes()));
        assert_eq!(PAGES.len(), 1);
        let wire: serde_json::Value = serde_json::to_value(&served).unwrap();
        let b0 = &wire["builtins"][0];
        assert_eq!(b0["artifact"]["artifactId"], RECORD_PAGE_ID);
        assert_eq!(b0["sha256"], page.sha256.as_str());
    }
    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(6))]
        #[test]
        fn a_workspace_record_page_replaces_the_builtin(generated in proptest::bool::ANY) {
            let page = crate::builtin_pages::PAGES[0].1;
                let mut inputs = [SOURCE,page.trim()]; if generated { inputs.reverse(); }
            let host = host_with(&inputs).with_authorizer(Fixture);
                let served = get_defs(&host, &query(), Some("reviewer@demo")).unwrap();
                assert_eq!(served.artifacts.len(), 2);
                let id = crate::builtin_pages::RECORD_PAGE_ID;
                assert!(served.artifacts.iter().any(|a| a.get().contains(id)));
                assert!(served.builtins.is_empty());
        }
    }
    #[test]
    fn oracle_admitted_document_and_missing_version_preserve_cell_state() {
        let (actor, host) = (Some("reviewer@demo"), host().with_authorizer(Fixture));
        let before = host.cell().unwrap().owner().verified_head().unwrap();
        let res = get_defs(&host, &query(), actor).unwrap();
        assert!(res.admitted && res.artifacts.len() == 1);
        assert_eq!(res.artifacts.first().unwrap().get(), SOURCE.trim());
        assert_eq!(res.registry, ["synthetic.library@1.0.0"]);
        assert!(res.diagnostics.is_none() && res.layout_diagnostics.is_none());
        let inst = installed(&host);
        let got = res.receipt.get();
        assert_eq!(got, inst.admission_receipt.as_deref().unwrap());
        let sha = norn_checker::admission_receipt_sha256(got).unwrap();
        assert_eq!(sha, res.receipt_sha256);
        let mut absent = query();
        absent.version = Some(999);
        assert_eq!(get_defs(&host, &absent, actor).unwrap_err().status, 404);
        let after = host.cell().unwrap().owner().verified_head().unwrap();
        assert_eq!(before, after);
    }
    struct OverBase {
        artifacts: Vec<serde_json::Value>,
        base_ids: Vec<String>,
        receipt: String,
        digest: String,
    }
    impl OverBase {
        fn admit() -> Self {
            let src =
                include_str!("../../../fixtures/demo/explorer/three-systems.definitions.json");
            let arts: Vec<norn_ir::ArtifactEnvelope> = serde_json::from_str(src).unwrap();
            let val = |a: &norn_ir::ArtifactEnvelope| {
                RuntimeValue::from_json(serde_json::to_value(a).unwrap()).unwrap()
            };
            let (base, cands): (Vec<_>, Vec<_>) = arts.iter().cloned().partition(|a| {
                a.artifact_id.starts_with("core.") || a.artifact_id.starts_with("std.")
            });
            let cv: Vec<_> = cands.iter().map(val).collect();
            let bv: Vec<_> = base.iter().map(val).collect();
            let (reg, lim) = (BTreeSet::new(), ResourceLimitProfile::norn_limits_v1());
            let ctx = EntityArtifactSetContext {
                registry: &reg,
                base: &base,
                tenant: None,
            };
            let rs = ReceiptSources::new(&cv, &bv).unwrap();
            let chk = check_artifact_set_with_receipt(&rs, &ctx, &lim).unwrap();
            assert!(chk.receipt.admitted, "{:?}", chk.diagnostics);
            let raw = chk.receipt.canonical_json().unwrap();
            Self {
                artifacts: arts
                    .iter()
                    .map(|a| serde_json::to_value(a).unwrap())
                    .collect(),
                base_ids: base.iter().map(|a| a.artifact_id.clone()).collect(),
                receipt: String::from_utf8(raw).unwrap(),
                digest: chk.receipt.content_sha256().unwrap(),
            }
        }
        fn retained(&self, artifacts: Vec<serde_json::Value>) -> InstalledDefinitionSet {
            let set = RuntimeValue::from_json(serde_json::Value::Array(artifacts)).unwrap();
            InstalledDefinitionSet {
                canonical_set: String::from_utf8(set.canonical_json().unwrap()).unwrap(),
                admission_receipt: Some(self.receipt.clone()),
                receipt_sha256: self.digest.clone(),
                ..installed(&host())
            }
        }
        fn position(&self, id: &str) -> usize {
            self.artifacts
                .iter()
                .position(|a| a["artifactId"] == id)
                .unwrap()
        }
        fn verify(&self, artifacts: Vec<serde_json::Value>) -> Result<Vec<String>, Refusal> {
            verify_retained(&self.retained(artifacts), host().scope())
        }
    }
    #[test]
    fn oracle_retained_base_definitions_verify_and_are_listed() {
        let adm = OverBase::admit();
        let (mut exp, mut rev) = (adm.base_ids.clone(), adm.artifacts.clone());
        exp.sort();
        rev.reverse();
        for set in [adm.artifacts.clone(), rev] {
            let mut listed = adm.verify(set).unwrap();
            listed.sort();
            assert!(!listed.is_empty() && listed == exp, "{listed:?}");
        }
    }
    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(3))]
        #[test]
        fn substituted_replayed_or_missing_base_artifacts_refuse(generated in "9[.][1-9][.][1-9]") {
            let adm = OverBase::admit();
            let a = adm.position(&adm.base_ids[0]);
            let b = adm.position(&adm.base_ids[1]);
            let unavail = "defs.receipt_context_unavailable";
            let mut sub = adm.artifacts.clone();
            sub[a]["lifecycle"] = "deprecated".into();
            assert_eq!(adm.verify(sub).unwrap_err().code, "host.error");
            let mut ver = adm.artifacts.clone();
            ver[a]["version"] = generated.as_str().into();
            assert_eq!(adm.verify(ver).unwrap_err().code, unavail);
            let mut rep = adm.artifacts.clone();
            rep[a]["version"] = "0.0.1".into();
            rep[a]["lifecycle"] = "superseded".into();
            assert_eq!(adm.verify(rep).unwrap_err().code, unavail);
            let mut dup = adm.artifacts.clone();
            dup[b] = dup[a].clone();
            assert_eq!(adm.verify(dup).unwrap_err().code, "host.error");
            let mut part = adm.artifacts.clone();
            part.remove(b);
            let r = adm.verify(part).unwrap_err();
            assert_eq!((r.status, r.code.as_str()), (409, unavail));
            let got = serde_json::to_string(&r).unwrap();
            let exp = serde_json::to_string(&context_unavailable()).unwrap();
            assert_eq!(got, exp);
        }
    }
    proptest::proptest! {
        #![proptest_config(proptest::test_runner::Config::with_cases(6))]
        #[test]
        fn retained_receipt_checks_sources_and_context_without_readmission(generated in "[a-f0-9]{64}") {
            let host = host();
            let inst = installed(&host);
            let verify = |set: &InstalledDefinitionSet| verify_retained(set, host.scope());
            let rewrite = |set: &mut InstalledDefinitionSet, k: &str, v: serde_json::Value| {
                let txt = set.admission_receipt.as_deref().unwrap();
                let mut r = RuntimeValue::from_json_text(txt).unwrap();
                let v = RuntimeValue::from_json_text(v.to_string()).unwrap();
                r.as_object_mut().unwrap().insert(k.into(), v);
                let out = String::from_utf8(r.canonical_json().unwrap()).unwrap();
                set.receipt_sha256 = norn_checker::admission_receipt_sha256(&out).unwrap();
                set.admission_receipt = Some(out);
            };
            assert!(verify(&inst).is_ok());
            let cases: [(&str, serde_json::Value, &str); 6] =
                serde_json::from_str(include_str!("../tests/fixtures/retained-receipt-mutations.json")).unwrap();
            for (k, v, exp) in cases {
                let mut bad = inst.clone();
                rewrite(&mut bad, k, v);
                assert_eq!(verify(&bad).unwrap_err().code, exp, "{k}");
            }
            let mut digest = inst.clone();
            digest.receipt_sha256 = generated;
            let mut source = inst;
            source.canonical_set = "[]".into();
            for bad in [digest, source] {
                assert_eq!(verify(&bad).unwrap_err().status, 500);
            }
        }
    }
}
