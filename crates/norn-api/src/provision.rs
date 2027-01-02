use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

use http::StatusCode;
use norn_cell::{CellError, HostStore, InstalledDefinitionInput, engine::SqlEngine};
use norn_ir::artifact_governance::direct_artifact_write_allowed;
use norn_ir::{ArtifactEnvelope, RuntimeValue};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use utoipa::ToSchema;

use crate::change_lock::Turn;
use crate::{
    authz::{AccessRequest, Authorizer, Operation, read_denied},
    host::DevHost,
    kernel_set::{self, AdmittedSet, KernelRefusal},
    refusal::{Refusal, RefusalDiagnostic, RefusalSpan},
    scope::{CellScope, ScopeQuery},
};

pub const PROVISION_PATH: &str = "/v1/cell:provision";

pub const MAX_PROVISION_BYTES: usize = 1 << 20;

pub mod codes {
    pub const NOT_PROVISIONED: &str = "cell.not_provisioned";
    pub const UNOPENABLE: &str = "cell.unopenable";
    pub const PROVISION_CONFLICT: &str = "cell.provision_conflict";
    pub const PROVISION_REFUSED: &str = "cell.provision_refused";
    pub const RESERVED_ARTIFACT: &str = "cell.reserved_artifact";
    pub const BASE_MISMATCH: &str = "cell.base_mismatch";
    pub const SCOPE_CONFLICT: &str = "cell.scope_conflict";
    pub const DIRECT_WRITE_FORBIDDEN: &str = "cell.direct_write_forbidden";
}

#[derive(Debug, Clone)]
pub struct TrustedBase {
    artifacts: Vec<ArtifactEnvelope>,
    ids: BTreeSet<String>,
    sha256: String,
    base_only: Arc<OnceLock<Result<AdmittedSet, KernelRefusal>>>,
}

impl TrustedBase {
    pub fn from_sources(sources: &[&str]) -> Result<Self, String> {
        let mut values = Vec::with_capacity(sources.len());
        for source in sources {
            values.push(RuntimeValue::from_json_text(source).map_err(|error| error.to_string())?);
        }
        Self::from_values(values)
    }

    pub fn from_values(values: Vec<RuntimeValue>) -> Result<Self, String> {
        let mut entries = Vec::with_capacity(values.len());
        for value in values {
            let artifact: ArtifactEnvelope = norn_ir::runtime::decode(&value)?;
            if !kernel_set::is_reserved(&artifact.artifact_id) {
                return Err(format!(
                    "{} is not in a reserved namespace",
                    artifact.artifact_id
                ));
            }
            entries.push((artifact, value));
        }
        entries.sort_by(|(left, _), (right, _)| left.artifact_id.cmp(&right.artifact_id));
        let ids: BTreeSet<String> = entries
            .iter()
            .map(|(artifact, _)| artifact.artifact_id.clone())
            .collect();
        if ids.len() != entries.len() {
            return Err("the trusted base repeats an artifact id".to_owned());
        }
        let (artifacts, values): (Vec<_>, Vec<_>) = entries.into_iter().unzip();
        let canonical = RuntimeValue::Array(values)
            .canonical_json()
            .map_err(|error| error.to_string())?;
        let canonical = String::from_utf8(canonical).map_err(|error| error.to_string())?;
        Ok(Self {
            artifacts,
            ids,
            sha256: norn_cell::retained::payload_sha256(&canonical),
            base_only: Arc::default(),
        })
    }

    #[must_use]
    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    #[must_use]
    pub const fn ids(&self) -> &BTreeSet<String> {
        &self.ids
    }
}

fn submitted_artifacts_schema() -> utoipa::openapi::schema::Array {
    utoipa::openapi::schema::ArrayBuilder::new()
        .items(utoipa::openapi::Ref::from_schema_name(
            "NornArtifactEnvelope",
        ))
        .description(Some(
            "The tenant's artifact envelopes; none in a reserved namespace (core., std.).",
        ))
        .build()
}

#[doc = " `POST /v1/cell:provision`."]
#[derive(Debug, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProvisionRequest {
    #[doc = " Lower-case hex SHA-256 of the trusted base the artifacts were"]
    #[doc = " authored against; it must be the host's."]
    pub base_sha256: String,
    #[doc = " The tenant's artifact envelopes. None may be in a reserved namespace"]
    #[doc = " (`core.`, `std.`): the host supplies the trusted base itself."]
    #[schema(schema_with = submitted_artifacts_schema)]
    pub artifacts: Vec<Box<RawValue>>,
}

#[derive(Deserialize)]
struct Named {
    #[serde(rename = "artifactId")]
    artifact_id: Option<String>,
}

#[doc = " Whether the call provisioned the cell or found it provisioned."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum ProvisionOutcome {
    #[doc = " This call created the cell."]
    Provisioned,
    #[doc = " The cell already holds exactly this submission; nothing was written."]
    Replayed,
}

#[doc = " The provisioned cell."]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProvisionReceipt {
    #[doc = " Whether this call created the cell."]
    pub outcome: ProvisionOutcome,
    #[doc = " The cell's logical identity, bound when it was created."]
    pub cell_id: String,
    #[doc = " The definitions version the submission was installed as."]
    pub definitions_version: u64,
    #[doc = " The checker's admission receipt digest for the installed set."]
    pub receipt_sha256: String,
    #[doc = " The trusted base the set was admitted against."]
    pub base_sha256: String,
}

pub fn authorize(
    authorizer: &dyn Authorizer,
    cell: &CellScope,
    scope: &ScopeQuery,
    actor: Option<&str>,
) -> Result<(), Refusal> {
    let decided = authorizer.authorize(&AccessRequest {
        scope: cell,
        actor,
        operation: Operation::ProvisionCell,
    });
    let scoped = cell.admit(scope.org_id.as_deref(), scope.environment_id.as_deref());
    if decided.is_err() || scoped.is_err() || actor.is_none() {
        return Err(read_denied());
    }
    Ok(())
}

#[must_use]
pub fn not_provisioned() -> Refusal {
    Refusal::new(
        StatusCode::NOT_FOUND,
        codes::NOT_PROVISIONED,
        "no cell is provisioned for this scope",
        "provision the cell with POST /v1/cell:provision before using it",
    )
}

#[must_use]
pub fn unopenable(reason: Option<&str>) -> Refusal {
    Refusal::new(
        StatusCode::SERVICE_UNAVAILABLE,
        codes::UNOPENABLE,
        "the cell cannot be opened; an operator must restore it (norn-cell-restore)",
        reason.unwrap_or("the cell's stored layout is not the one its definitions rebuild"),
    )
}

#[must_use]
pub fn already_provisioned() -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        codes::PROVISION_CONFLICT,
        "the cell already exists",
        "this host serves an existing cell; a cell is provisioned once, by its host",
    )
}

fn conflict() -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        codes::PROVISION_CONFLICT,
        "the cell is already provisioned from different definitions",
        "a cell is provisioned once; change its definitions through the definition routes",
    )
}

fn refused(diagnostics: Vec<RefusalDiagnostic>) -> Refusal {
    let mut refusal = Refusal::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        codes::PROVISION_REFUSED,
        "the submitted definitions are not admissible",
        "each diagnostic names the rule and where in the submission it applies",
    );
    refusal.diagnostics = diagnostics;
    refusal
}

#[must_use]
pub fn unservable(detail: impl Into<String>) -> Refusal {
    refused(vec![RefusalDiagnostic {
        code: codes::PROVISION_REFUSED.to_owned(),
        severity: "error".to_owned(),
        message: detail.into(),
        law: None,
        span: None,
        witness: None,
    }])
}

pub(crate) fn provisioning_refusal(error: CellError) -> Refusal {
    if matches!(
        error,
        CellError::SettingDatesUnreadable { .. } | CellError::LawsNotApplied { .. }
    ) {
        unservable(error.to_string())
    } else if let Some(limit) = error.payload_limit() {
        crate::cell_definitions::too_large(limit)
    } else {
        Refusal::host(error)
    }
}

pub(crate) fn tenant_artifacts(
    cell: &CellScope,
    sources: &[impl std::ops::Deref<Target = RawValue>],
    refused: fn(Vec<RefusalDiagnostic>) -> Refusal,
) -> Result<Vec<ArtifactEnvelope>, Refusal> {
    let mut reserved = Vec::new();
    let mut malformed = Vec::new();
    let mut tenant = Vec::with_capacity(sources.len());
    for (index, source) in sources.iter().enumerate() {
        match kernel_set::json_decode::decode_artifact_text(source.get()) {
            Ok(artifact) => {
                if kernel_set::is_reserved(&artifact.artifact_id) {
                    reserved.push(RefusalDiagnostic::error(
                        codes::RESERVED_ARTIFACT,
                        format!("{} is in a reserved namespace", artifact.artifact_id),
                        format!("/artifacts/{index}/artifactId"),
                    ));
                } else {
                    tenant.push(artifact);
                }
            }
            Err(error) => {
                let id = serde_json::from_str::<Named>(source.get())
                    .ok()
                    .and_then(|named| named.artifact_id);
                match id.as_deref() {
                    Some(id) if kernel_set::is_reserved(id) => {
                        reserved.push(RefusalDiagnostic::error(
                            codes::RESERVED_ARTIFACT,
                            format!("{id} is in a reserved namespace"),
                            format!("/artifacts/{index}/artifactId"),
                        ));
                    }
                    Some(_) => malformed.push(RefusalDiagnostic::error(
                        crate::refusal::codes::INVALID_REQUEST,
                        format!("not an artifact envelope: {error}"),
                        format!("/artifacts/{index}"),
                    )),
                    None => malformed.push(RefusalDiagnostic::error(
                        crate::refusal::codes::INVALID_REQUEST,
                        "an artifact envelope names its artifactId",
                        format!("/artifacts/{index}/artifactId"),
                    )),
                }
            }
        }
    }
    if !reserved.is_empty() {
        let mut refusal = Refusal::new(
            StatusCode::BAD_REQUEST,
            codes::RESERVED_ARTIFACT,
            "the submission carries an artifact in a reserved namespace",
            "core. and std. name the trusted base, which the host supplies; submit only your own artifacts",
        );
        refusal.diagnostics = reserved;
        return Err(refusal);
    }
    if !malformed.is_empty() {
        let mut refusal = Refusal::invalid("the submission's artifacts are not artifact envelopes");
        refusal.diagnostics = malformed;
        return Err(refusal);
    }
    let outside = check_tenant_scope(cell, &tenant);
    if !outside.is_empty() {
        return Err(refused(outside));
    }
    if tenant
        .iter()
        .any(|artifact| kernel_set::is_reserved(&artifact.artifact_id))
    {
        return Err(Refusal::host(
            "a reserved artifact passed the submission check",
        ));
    }
    Ok(tenant)
}

fn check_tenant_scope(cell: &CellScope, tenant: &[ArtifactEnvelope]) -> Vec<RefusalDiagnostic> {
    tenant
        .iter()
        .enumerate()
        .filter(|(_, artifact)| {
            norn_checker::scope_conflict(&cell.as_scope_ref(), &artifact.scope).is_some()
        })
        .map(|(index, artifact)| {
            RefusalDiagnostic::error(
                codes::SCOPE_CONFLICT,
                format!(
                    "{} is scoped outside the cell being provisioned",
                    artifact.artifact_id
                ),
                format!("/artifacts/{index}/scope"),
            )
        })
        .collect()
}

pub fn admit_submission(
    base: &TrustedBase,
    cell: &CellScope,
    body: &str,
    turn: &Turn<'_>,
) -> Result<AdmittedSet, Refusal> {
    if body.len() > MAX_PROVISION_BYTES {
        return Err(Refusal::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            "request.too_large",
            "the request body exceeds the host bound",
            "a provisioning body is at most 1 MiB",
        ));
    }
    kernel_set::reject_lossy_ir_numbers(body).map_err(Refusal::invalid)?;
    let request: ProvisionRequest = serde_json::from_str(body).map_err(|error| {
        Refusal::invalid(format!(
            "the request body is not a provisioning submission: {error}"
        ))
    })?;
    if request.base_sha256 != base.sha256 {
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            codes::BASE_MISMATCH,
            "the submission was authored against another trusted base",
            format!(
                "this host's trusted base is sha256 {}; rebuild the submission against it",
                base.sha256
            ),
        ));
    }
    let tenant = tenant_artifacts(cell, &request.artifacts, refused)?;
    let mut governed = Vec::new();
    for (index, artifact) in tenant.iter().enumerate() {
        if !direct_artifact_write_allowed(&artifact.kind(), &artifact.lifecycle) {
            governed.push(RefusalDiagnostic::error(
                codes::DIRECT_WRITE_FORBIDDEN,
                format!(
                    "{} cannot be directly written in {:?} lifecycle",
                    artifact.artifact_id, artifact.lifecycle
                ),
                format!("/artifacts/{index}/lifecycle"),
            ));
        }
    }
    if !governed.is_empty() {
        return Err(refused(governed));
    }
    let base_outside: Vec<RefusalDiagnostic> = base
        .artifacts
        .iter()
        .filter(|artifact| {
            norn_checker::scope_conflict(&cell.as_scope_ref(), &artifact.scope).is_some()
        })
        .map(|artifact| {
            RefusalDiagnostic::error(
                codes::SCOPE_CONFLICT,
                format!(
                    "{} in the trusted base is scoped outside the cell being provisioned",
                    artifact.artifact_id
                ),
                "/baseSha256",
            )
        })
        .collect();
    if !base_outside.is_empty() {
        return Err(refused(base_outside));
    }
    let admitted = if tenant.is_empty() {
        base.base_only
            .get_or_init(|| kernel_set::admit_with_base(turn, &base.artifacts, &base.ids))
            .clone()
    } else {
        let mut artifacts = base.artifacts.clone();
        artifacts.extend(tenant.iter().cloned());
        kernel_set::admit_with_base(turn, &artifacts, &base.ids)
    };
    admitted.map_err(|refusal| match refusal {
        KernelRefusal::Refused(findings) => refused(placed(&findings, &tenant)),
        KernelRefusal::Invalid(detail) => unservable(detail),
        KernelRefusal::TooLarge(limit) => crate::cell_definitions::set_too_large(limit),
    })
}

pub(crate) fn placed(
    findings: &[norn_checker::Diagnostic],
    tenant: &[ArtifactEnvelope],
) -> Vec<RefusalDiagnostic> {
    let position = |id: &str| {
        tenant
            .iter()
            .position(|artifact| artifact.artifact_id == id)
    };
    findings
        .iter()
        .filter_map(|finding| {
            let mut diagnostic =
                RefusalDiagnostic::from_checker(std::slice::from_ref(finding), "").pop()?;
            diagnostic.span = finding
                .artifact_id
                .as_deref()
                .and_then(position)
                .map(|index| RefusalSpan {
                    pointer: format!(
                        "/artifacts/{index}{}",
                        finding
                            .span
                            .as_ref()
                            .map_or("", |span| span.pointer.as_str())
                    ),
                });
            Some(diagnostic)
        })
        .collect()
}

#[must_use]
pub fn install_input(
    admitted: &kernel_set::Admission,
    installed_at: u64,
) -> InstalledDefinitionInput {
    InstalledDefinitionInput {
        canonical_set: admitted.canonical_set().to_owned(),
        registry: vec![],
        receipt_sha256: admitted.receipt_sha256().to_owned(),
        admission_receipt: Some(admitted.receipt().to_owned()),
        readmission: None,
        diff: serde_json::json!({}),
        installed_at,
        layout: None,
    }
}

fn receipt<E: SqlEngine>(
    store: &HostStore<E>,
    base: &TrustedBase,
    outcome: ProvisionOutcome,
) -> Result<ProvisionReceipt, Refusal> {
    let first = store
        .read()
        .installed_definitions(Some(1))
        .map_err(Refusal::host)?
        .ok_or_else(|| Refusal::host("the provisioned cell has no first revision"))?;
    let cell_id = store
        .cell_id()
        .map_err(Refusal::host)?
        .ok_or_else(|| Refusal::host("the provisioned cell has no identity"))?;
    Ok(ProvisionReceipt {
        outcome,
        cell_id: String::from(cell_id),
        definitions_version: first.version,
        receipt_sha256: first.receipt_sha256,
        base_sha256: base.sha256.clone(),
    })
}

#[doc = " Provision the scope's cell from the caller's definitions (owner only)."]
#[doc = ""]
#[doc = " One engine transaction (HOST-PROVISION-ATOMIC) writes the store schema, the"]
#[doc = " scope binding, a fresh cell identity, the definitions, their receipt and"]
#[doc = " the ledger commit together, or nothing. The host calls this on a fresh"]
#[doc = " engine after [`authorize`] and [`admit_submission`]; `now_ms` is the host"]
#[doc = " clock (Unix milliseconds), recorded as the install time."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = " `cell.provision_conflict` (409) when the engine already holds a cell"]
#[doc = " provisioned from something else; `host.error` (500) for a storage failure,"]
#[doc = " which leaves the engine as it was."]
#[utoipa::path(post, path = "/v1/cell:provision", params(ScopeQuery), request_body = ProvisionRequest, responses((status = 200, description = "The cell was provisioned, or already holds exactly this submission.", body = ProvisionReceipt), (status = 400, description = "The request was refused as invalid, or carries an artifact in a reserved namespace.", body = Refusal), (status = 403, description = "The request was refused: scope or authority denied.", body = Refusal), (status = 405, description = "The request was refused: the route takes POST.", body = Refusal), (status = 409, description = "The request was refused: the cell holds other definitions, or the submission names another trusted base.", body = Refusal), (status = 413, description = "The request was refused: the body exceeds the host bound, or the installed definitions together would be too large (`defs.set_too_large`).", body = Refusal), (status = 422, description = "The request was refused: the definitions are not admissible.", body = Refusal), (status = 500, description = "The request was refused: host failure.", body = Refusal), (status = 503, description = "The request was refused: the scope's stored cell cannot be opened, or a change of definitions is still being checked (`defs.busy`, retryable).", body = Refusal)))]
pub fn provision_cell<E: SqlEngine>(
    engine: E,
    scope: &CellScope,
    base: &TrustedBase,
    admitted: &AdmittedSet,
    now_ms: u64,
) -> Result<(HostStore<E>, ProvisionReceipt), Refusal> {
    let input = install_input(admitted, now_ms);
    let model =
        crate::host::reopen_model(&input.canonical_set, crate::kernel_set::Serving::ACTIONS)?;
    let store =
        HostStore::provision_definitions(engine, model, &input, &scope.key()).map_err(|error| {
            if matches!(error, CellError::IdempotencyConflict(_)) {
                conflict()
            } else {
                provisioning_refusal(error)
            }
        })?;
    let receipt = receipt(&store, base, ProvisionOutcome::Provisioned)?;
    Ok((store, receipt))
}

pub fn first_revision_base<E: SqlEngine>(host: &DevHost<E>) -> Result<TrustedBase, Refusal> {
    let _epoch = host.definition_read()?;
    let cell = host.cell()?;
    let first = cell
        .owner()
        .read()
        .installed_definitions(Some(1))
        .map_err(Refusal::host)?
        .ok_or_else(conflict)?;
    let ids = kernel_set::base_ids(first.admission_receipt.as_deref()).map_err(Refusal::host)?;
    let RuntimeValue::Array(values) =
        RuntimeValue::from_json_text(&first.canonical_set).map_err(Refusal::host)?
    else {
        return Err(Refusal::host(
            "retained definitions must be an artifact array",
        ));
    };
    let mut base = Vec::new();
    for value in values {
        let artifact: ArtifactEnvelope = norn_ir::runtime::decode(&value).map_err(Refusal::host)?;
        let in_base = if first.admission_receipt.is_none() {
            kernel_set::is_reserved(&artifact.artifact_id)
        } else {
            ids.contains(&artifact.artifact_id)
        };
        if in_base {
            base.push(value);
        }
    }
    if first.admission_receipt.is_some() && base.len() != ids.len() {
        return Err(Refusal::host(
            "first revision does not contain its receipted base",
        ));
    }
    TrustedBase::from_values(base).map_err(Refusal::host)
}

pub fn replay<E: SqlEngine>(
    host: &DevHost<E>,
    base: &TrustedBase,
    admitted: &AdmittedSet,
) -> Result<ProvisionReceipt, Refusal> {
    let _epoch = host.definition_read()?;
    let cell = host.cell()?;
    let store = cell.owner();
    let first = store
        .read()
        .installed_definitions(Some(1))
        .map_err(Refusal::host)?
        .ok_or_else(conflict)?;
    if first.canonical_set != admitted.canonical_set()
        || first.receipt_sha256 != admitted.receipt_sha256()
    {
        return Err(conflict());
    }
    receipt(store, base, ProvisionOutcome::Replayed)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, reason = "contract fixtures")]
mod tests {
    use super::*;
    use crate::change_lock::ChangeLock;
    use hegel::generators as gs;

    const UNITS: &str = include_str!("../../../registry/core/artifacts/core.units.json");

    fn cell() -> CellScope {
        CellScope {
            org_id: "org_a".into(),
            environment_id: "prod".into(),
        }
    }

    #[hegel::test(crate::hegel_cases(12))]
    fn submission_fences_reserved_ids_scope_and_size(tc: hegel::TestCase) {
        use serde_json::json;
        let prefix = tc.draw(gs::from_regex("core|std"));
        let suffix = tc.draw(gs::from_regex("[a-z]{1,16}"));
        let index = tc.draw(crate::ints::<usize>(0, 7));
        let extra = tc.draw(crate::ints::<usize>(1, 255));
        let foreign = tc.draw(gs::from_regex("foreign_[a-z]{1,10}"));
        let base = TrustedBase::from_sources(&[UNITS]).unwrap();
        let mut artifacts = (0..index)
            .map(|i| json!({"artifactId":format!("tenant.x{i}")}))
            .collect::<Vec<_>>();
        artifacts.push(json!({"artifactId":format!("{prefix}.{suffix}"),"forged":true}));
        let submit = |body: &str| {
            admit_submission(&base, &cell(), body, &ChangeLock::default().whenever_free())
                .expect_err("must refuse")
        };
        let refusal =
            submit(&json!({"baseSha256":base.sha256(),"artifacts":artifacts}).to_string());
        assert_eq!(refusal.code, codes::RESERVED_ARTIFACT);
        assert_eq!(refusal.status, 400);
        assert_eq!(
            refusal.diagnostics[0].span.as_ref().unwrap().pointer,
            format!("/artifacts/{index}/artifactId")
        );
        assert_eq!(
            submit(&" ".repeat(MAX_PROVISION_BYTES.saturating_add(extra))).status,
            413
        );
        let mismatch = submit(&json!({"baseSha256":"0".repeat(64),"artifacts":[]}).to_string());
        assert_eq!(mismatch.status, 409);
        assert_eq!(mismatch.code, codes::BASE_MISMATCH);
        assert!(mismatch.explanation.contains(base.sha256()));
        for bad in [
            "",
            "[]",
            r#"{"artifacts":[]}"#,
            r#"{"baseSha256":"x","artifacts":[],"more":1}"#,
            &json!({"baseSha256":base.sha256(),"artifacts":[{}]}).to_string(),
        ] {
            assert_eq!(submit(bad).status, 400);
        }
        let mut unit: ArtifactEnvelope = serde_json::from_str(UNITS).unwrap();
        unit.scope = norn_ir::ScopeRef {
            org_id: Some(foreign),
            environment_id: Some("prod".into()),
            ..Default::default()
        };
        let scoped = TrustedBase::from_sources(&[&serde_json::to_string(&unit).unwrap()]).unwrap();
        let body = json!({"baseSha256":scoped.sha256(),"artifacts":[]}).to_string();
        let err = admit_submission(
            &scoped,
            &cell(),
            &body,
            &ChangeLock::default().whenever_free(),
        )
        .expect_err("scope");
        assert_eq!(err.code, codes::PROVISION_REFUSED);
        assert!(
            err.diagnostics
                .iter()
                .any(|d| d.code == codes::SCOPE_CONFLICT)
        );
    }

    #[hegel::test(crate::hegel_cases(12))]
    fn a_first_setup_is_accepted_exactly_when_its_set_fits(tc: hegel::TestCase) {
        use serde_json::json;
        let entity = json!({"irVersion": "0.1", "artifactId": "shop.Item.entity", "kind": "entity",
            "namespace": "shop", "name": "Item", "version": "1.0.0", "lifecycle": "draft",
            "scope": {"orgId": "org_a", "environmentId": "prod"}, "dependencies": [],
            "provenance": {"source": "authoring_sdk"},
            "payload": {"entityVersion": "2.0", "objectType": {"name": "shop.Item",
                "properties": [{"id": "label", "type": {"kind": "text"}}]}}});
        let artifacts = tc.draw(gs::booleans()).then_some(entity);
        let submit = |changes: ChangeLock| {
            let base = TrustedBase::from_sources(&[UNITS]).unwrap();
            let body =
                json!({"baseSha256": base.sha256(), "artifacts": Vec::from_iter(&artifacts)});
            admit_submission(&base, &cell(), &body.to_string(), &changes.whenever_free())
        };
        let whole = submit(ChangeLock::default()).unwrap().canonical_set().len();
        let limit = whole
            .saturating_add(1)
            .saturating_sub(tc.draw(crate::ints(0_usize, 3)));
        match submit(ChangeLock::at_most(limit)) {
            Ok(admitted) => {
                assert_eq!(admitted.canonical_set().len(), whole);
                assert!(whole <= limit, "{whole} at {limit}");
            }
            Err(refused) => {
                let code = crate::cell_definitions::codes::SET_TOO_LARGE;
                assert_eq!((refused.status, refused.code.as_str()), (413, code));
                assert!(whole > limit, "{whole} at {limit}");
            }
        }
    }

    #[test]
    fn a_first_setup_names_every_setting_whose_date_cannot_be_read() {
        use serde_json::json;
        let setting = |name: &str| {
            json!({"irVersion": "0.1", "artifactId": format!("shop.{name}.setting"),
                "kind": "setting", "namespace": "shop", "name": name, "version": "1.0.0",
                "lifecycle": "draft", "scope": {"orgId": "org_a", "environmentId": "prod"},
                "dependencies": [], "provenance": {"source": "authoring_sdk"},
                "payload": {"settingVersion": "0.1", "settingKey": format!("shop.{name}"),
                    "valueType": "boolean", "value": true, "effectiveFrom": "soon",
                    "review": {"state": "active"}, "scopeRequired": []}})
        };
        let base = TrustedBase::from_sources(&[UNITS]).unwrap();
        let artifacts = [setting("rate"), setting("limit")];
        let body = json!({"baseSha256": base.sha256(), "artifacts": artifacts}).to_string();
        let admitted = admit_submission(
            &base,
            &cell(),
            &body,
            &ChangeLock::default().whenever_free(),
        )
        .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let engine = norn_cell::engine::NativeEngine::open(
            &directory.path().join("cell.db"),
            norn_cell::StoreOptions::default(),
        )
        .unwrap();
        let refused = provision_cell(engine, &cell(), &base, &admitted, 1)
            .err()
            .unwrap();
        assert_eq!(refused.status, 422);
        assert_eq!(refused.code, codes::PROVISION_REFUSED);
        for name in ["shop.rate", "shop.limit"] {
            assert!(refused.diagnostics[0].message.contains(name), "{refused:?}");
        }
    }

    #[hegel::test(crate::hegel_cases(6))]
    fn kernel_model_refuses_a_supertype_outside_the_subtype_scope(tc: hegel::TestCase) {
        use serde_json::json;
        let narrow = tc.draw(gs::from_regex("t_[a-z]{1,8}"));
        let sub_tenant = tc
            .draw(gs::booleans())
            .then(|| tc.draw(gs::from_regex("t_[a-z]{1,8}")));
        tc.assume(sub_tenant.as_ref() != Some(&narrow));
        let entity = |name: &str, tenant: Option<&str>, object: serde_json::Value| {
            serde_json::from_value::<ArtifactEnvelope>(json!({
                "irVersion": "0.1", "artifactId": format!("shop.{name}.entity"), "kind": "entity",
                "namespace": "shop", "name": name, "version": "1.0.0", "lifecycle": "draft",
                "scope": {"orgId": "org_a", "environmentId": "prod", "tenantId": tenant},
                "dependencies": [], "provenance": {"source": "authoring_sdk"},
                "payload": {"entityVersion": "2.0", "objectType": object}
            }))
            .unwrap()
        };
        let sup = entity(
            "SuperNarrow",
            Some(&narrow),
            json!({"name": "shop.SuperNarrow", "properties": [{"id": "code", "type": {"kind": "text"}}], "identity": [{"name": "primary", "properties": ["code"]}]}),
        );
        let sub = entity(
            "SubBroad",
            sub_tenant.as_deref(),
            json!({"name": "shop.SubBroad", "extends": "shop.SuperNarrow", "properties": []}),
        );
        let err = kernel_set::kernel_model(&[sup, sub]).err();
        assert!(matches!(err, Some(KernelRefusal::Refused(_))), "{err:?}");
    }

    #[test]
    fn admit_submission_enforces_direct_artifact_write_governance() {
        use serde_json::json;
        let base = TrustedBase::from_sources(&[UNITS]).unwrap();
        let entity = |lifecycle: &str| {
            json!({
                "irVersion": "0.1",
                "artifactId": "shop.Item.entity",
                "kind": "entity",
                "namespace": "shop",
                "name": "Item",
                "version": "1.0.0",
                "lifecycle": lifecycle,
                "scope": {"orgId": "org_a", "environmentId": "prod"},
                "dependencies": [],
                "provenance": {"source": "authoring_sdk"},
                "payload": {
                    "entityVersion": "2.0",
                    "objectType": {
                        "name": "shop.Item",
                        "properties": [{"id": "code", "type": {"kind": "text"}}],
                        "identity": [{"name": "primary", "properties": ["code"]}]
                    }
                }
            })
        };
        let source_schema = json!({
            "irVersion": "0.1",
            "artifactId": "shop.Import.source_schema",
            "kind": "source_schema",
            "namespace": "shop",
            "name": "Import",
            "version": "1.0.0",
            "lifecycle": "active",
            "scope": {"orgId": "org_a", "environmentId": "prod"},
            "dependencies": [],
            "provenance": {"source": "authoring_sdk"},
            "payload": {}
        });
        let submit = |artifact: serde_json::Value| {
            let body = json!({"baseSha256": base.sha256(), "artifacts": [artifact]}).to_string();
            admit_submission(
                &base,
                &cell(),
                &body,
                &ChangeLock::default().whenever_free(),
            )
        };
        let err = submit(entity("active")).expect_err("active entity must be refused");
        assert_eq!(err.code, codes::PROVISION_REFUSED);
        assert_eq!(err.status, 422);
        assert!(err.diagnostics.iter().any(|d| {
            d.code == codes::DIRECT_WRITE_FORBIDDEN
                && d.span.as_ref().map(|s| s.pointer.as_str()) == Some("/artifacts/0/lifecycle")
        }));
        assert!(submit(entity("draft")).is_ok());
        assert!(submit(source_schema).is_ok());
    }
}
