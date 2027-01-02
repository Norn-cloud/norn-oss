use http::StatusCode;
use norn_cell::{InstalledDefinitionSet, engine::SqlEngine, store::DefinitionSnapshot};
use serde_json::{Value, json};

use super::DefinitionsChangeRequest;
use crate::authz::read_denied;
use crate::host::DevHost;
use crate::policy::current_actor;
use crate::principal::AttrValue;
use crate::refusal::Refusal;

#[derive(Clone, Copy)]
pub(crate) enum Mode {
    Plan,
    Review,
    Apply { include_advisory: bool },
}

impl Mode {
    pub(super) const fn advisory(self) -> bool {
        match self {
            Self::Plan | Self::Review => true,
            Self::Apply { include_advisory } => include_advisory,
        }
    }
}

pub(super) struct Guard {
    pub(super) expected_version: Option<u64>,
    pub(super) snapshot: Option<DefinitionSnapshot>,
    dates: Vec<String>,
}

pub(crate) fn stale_snapshot() -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        "defs.stale",
        "the reviewed change or its snapshot is stale",
        "review the definitions, inputs and current access again",
    )
}

fn attribute(value: &AttrValue) -> Result<Value, Refusal> {
    match value {
        AttrValue::String(text) => Ok(json!(text)),
        AttrValue::Bool(flag) => Ok(json!(flag)),
        AttrValue::Long(number) => Ok(json!({"long":number.to_string()})),
        AttrValue::Set(values) => values
            .iter()
            .map(attribute)
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        AttrValue::Record(_) | AttrValue::Entity(_) => Err(read_denied()),
    }
}

fn context<E: SqlEngine>(
    host: &DevHost<E>,
    actor: Option<&str>,
    active: &InstalledDefinitionSet,
    candidate: (&str, &[String]),
    inputs: &str,
) -> Result<String, Refusal> {
    let identity = host
        .authorizer
        .authority_identity()
        .or_else(|| {
            host.authorizer
                .authority_failure()
                .map(|_reason| (active.version, active.receipt_sha256.clone()))
        })
        .ok_or_else(read_denied)?;
    if identity.0 != active.version || identity.1 != active.receipt_sha256 {
        return Err(stale_snapshot());
    }
    let principal = actor
        .and_then(|id| host.authorizer.verified_principal(id))
        .ok_or_else(read_denied)?;
    let caller = current_actor(&principal.subject).ok_or_else(read_denied)?;
    let attributes = caller
        .attributes
        .iter()
        .map(|(key, value)| attribute(value).map(|value| (key, value)))
        .collect::<Result<Vec<_>, _>>()?;
    norn_ir::canonical::domain_hash_hex(
        b"norn.definitions.impact/1",
        &(
            host.scope(),
            principal,
            caller.auth_method,
            caller.represents,
            attributes,
            identity,
            candidate,
            inputs,
        ),
    )
    .map_err(Refusal::host)
}

impl Guard {
    pub(super) fn capture<E: SqlEngine>(
        host: &DevHost<E>,
        actor: Option<&str>,
        request: &DefinitionsChangeRequest,
        active: &InstalledDefinitionSet,
        candidate: (&str, &[String]),
        mode: Mode,
    ) -> Result<Self, Refusal> {
        let expected_version = request.expected_version;
        let expected = request.expected_snapshot.as_deref();
        let Some(inputs) = request.impact_context.as_deref() else {
            if expected.is_some() {
                return Err(Refusal::invalid("expectedSnapshot requires impactContext"));
            }
            return Ok(Self {
                expected_version,
                snapshot: None,
                dates: Vec::new(),
            });
        };
        if cfg!(target_arch = "wasm32") {
            return Err(Refusal::invalid(
                "snapshot-bound definition reviews are unavailable on this target",
            ));
        }
        if inputs.len() != 64
            || !inputs
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        {
            return Err(Refusal::invalid(
                "impactContext must be a lowercase SHA-256 digest",
            ));
        }
        if matches!(mode, Mode::Apply { .. }) && expected.is_none() {
            return Err(Refusal::invalid(
                "a reviewed apply requires expectedSnapshot",
            ));
        }
        let mut binding = context(host, actor, active, candidate, inputs)?;
        if !request.approved_law_changes.is_empty() {
            let ids: std::collections::BTreeSet<_> = request.approved_law_changes.iter().collect();
            binding = norn_ir::canonical::domain_hash_hex(
                b"norn.definitions.law-approval/1",
                &(&binding, ids),
            )
            .map_err(Refusal::host)?;
        }
        let cell = host.cell()?;
        let store = cell.owner();
        let snapshot = store
            .definition_snapshot(&binding)
            .map_err(Refusal::from_compute)?;
        if expected.is_some_and(|pin| pin != snapshot.handle())
            || expected_version.is_some_and(|version| version != active.version)
            || store
                .read()
                .active_definitions_version()
                .map_err(Refusal::host)?
                != Some(active.version)
        {
            return Err(stale_snapshot());
        }
        Ok(Self {
            expected_version,
            snapshot: Some(snapshot),
            dates: candidate.1.to_vec(),
        })
    }

    pub(super) fn check_dates(&self, canonical_set: &str, at: u64) -> Result<(), Refusal> {
        if self.dates.is_empty() {
            return Ok(());
        }
        let set = crate::kernel_set::retained_artifacts(canonical_set).map_err(Refusal::host)?;
        let dates = DefinitionSnapshot::law_dates(&set, at).map_err(Refusal::from_compute)?;
        if dates == self.dates {
            Ok(())
        } else {
            Err(stale_snapshot())
        }
    }

    pub(super) fn disclose(&self, error: Refusal) -> Refusal {
        if self.snapshot.is_none() {
            return error;
        }
        let code = match error.code.as_str() {
            "defs.stale" => return stale_snapshot(),
            crate::refusal::codes::CELL_BUSY => return error,
            super::codes::LIVE_DATA_REFUSED | super::codes::MIGRATION_REFUSED => &error.code,
            _ => super::codes::REFUSED,
        };
        let status =
            StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        Refusal::new(
            status,
            code,
            "the cell could not admit the reviewed change",
            Refusal::UNPROVEN_DETAIL,
        )
    }
}
