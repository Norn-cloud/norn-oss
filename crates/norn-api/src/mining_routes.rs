//! Governed HTTP service for `POST /v1/mining:discover` (`MINE-CONS-1`):
//! exact anchored conservation candidate discovery over bounded observed flows.

use std::collections::BTreeMap;

use http::StatusCode;
use norn_cell::engine::SqlEngine;
use norn_cell::mining::{
    ConservationSuggestion, ObservedFlow, SuggestionStatus, suggest_conservation,
};
use norn_checker::obligations::conservation::{Coordinate, Failure, Rational};
use norn_ir::{UnitRef, UnitSystem};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::authz::read_denied;
use crate::host::DevHost;
use crate::refusal::{Refusal, RefusalCategory};
use crate::scope::ScopeQuery;

/// HTTP path of the conservation discovery route.
pub const MINING_DISCOVER_PATH: &str = "/v1/mining:discover";

/// Exact rational number (`numerator / denominator`) in wire JSON.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MiningRational {
    /// Signed exact numerator.
    pub numerator: i64,
    /// Non-zero exact denominator (defaults to `1`).
    #[serde(default = "default_denominator")]
    pub denominator: i64,
}

const fn default_denominator() -> i64 {
    1
}

impl MiningRational {
    fn to_rational(self, label: &str) -> Result<Rational, Refusal> {
        Rational::new(self.numerator, self.denominator).ok_or_else(|| {
            Refusal::invalid(format!(
                "invalid rational {}/{} for {label}",
                self.numerator, self.denominator
            ))
        })
    }

    const fn from_rational(value: Rational) -> Self {
        Self {
            numerator: value.numerator(),
            denominator: value.denominator(),
        }
    }
}

/// One conserved-functional coordinate submitted to `POST /v1/mining:discover`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MiningCoordinate {
    /// Stable coordinate identifier.
    pub id: String,
    /// Exact scope partition bindings (book, currency, valuation basis).
    #[serde(default)]
    pub scope: BTreeMap<String, String>,
    /// Unit system (`ucum` or `qudt`; defaults to `ucum`).
    #[serde(default = "default_unit_system", alias = "unit_system")]
    pub unit_system: String,
    /// Unit code within the declared system.
    #[serde(alias = "unit_code")]
    pub unit_code: String,
    /// Initial coordinate weight (defaults to `1/1`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weight: Option<MiningRational>,
}

fn default_unit_system() -> String {
    "ucum".to_owned()
}

/// One observed flow transition submitted to `POST /v1/mining:discover`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MiningObservedFlow {
    /// Source record or version identity within the pinned window.
    pub record: String,
    /// One exact rational delta per coordinate.
    pub delta: Vec<MiningRational>,
}

/// Request body for `POST /v1/mining:discover`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MiningDiscoverRequest {
    /// Immutable caller-supplied window identity.
    pub window: String,
    /// Coordinates of the candidate conserved functional.
    pub coordinates: Vec<MiningCoordinate>,
    /// Bounded observed flows over the coordinates.
    pub observations: Vec<MiningObservedFlow>,
    /// Prefix length used for discovery before checking the full window.
    #[serde(alias = "training_records")]
    pub training_records: usize,
    /// Per-coordinate anchor weights (`null` for free coordinates).
    pub anchors: Vec<Option<MiningRational>>,
}

/// Discovered coordinate weight in the response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MiningCandidateCoordinate {
    /// Stable coordinate identifier.
    pub id: String,
    /// Exact scope partition bindings.
    pub scope: BTreeMap<String, String>,
    /// Unit system (`ucum` or `qudt`).
    pub unit_system: String,
    /// Exact unit code.
    pub unit_code: String,
    /// Discovered exact rational weight.
    pub weight: MiningRational,
}

/// Unbalanced counterexample witness retained from full-window verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct MiningCounterexample {
    /// Observed record identity that failed to balance.
    pub record: String,
    /// Representative coordinate of the unbalanced partition.
    pub coordinate: String,
    /// Exact nonzero weighted residual.
    pub residual: MiningRational,
}

/// Canonical response returned by `POST /v1/mining:discover`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct NornMiningDiscoverResponse {
    /// Stable wire contract format identifier (`norn.mining.conservation/1`).
    pub format: String,
    /// Always `"suggested_not_admitted"` (`MINE-CONS-1`).
    pub status: String,
    /// Pinned window identity echoed from the request.
    pub window: String,
    /// Candidate coordinates with discovered exact rational weights.
    pub coordinates: Vec<MiningCandidateCoordinate>,
    /// Number of initial records used for discovery.
    pub training_records: usize,
    /// Observed record identities that balanced under the candidate functional.
    pub supporting_records: Vec<String>,
    /// Observed record identities that did not balance, with exact residuals.
    pub counterexamples: Vec<MiningCounterexample>,
}

fn parse_unit_system(raw: &str) -> Result<UnitSystem, Refusal> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "ucum" => Ok(UnitSystem::Ucum),
        "qudt" => Ok(UnitSystem::Qudt),
        other => Err(Refusal::invalid(format!(
            "unsupported unitSystem `{other}`; expected ucum or qudt"
        ))),
    }
}

fn unit_system_str(system: UnitSystem) -> &'static str {
    match system {
        UnitSystem::Ucum => "ucum",
        UnitSystem::Qudt => "qudt",
    }
}

/// Authorize a scoped read caller before inspecting or running conservation discovery.
pub fn authorize_mining<'h, E: SqlEngine>(
    host: &'h DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
) -> Result<std::sync::RwLockReadGuard<'h, ()>, Refusal> {
    let actor = actor.ok_or_else(read_denied)?;
    crate::routes::admit_definition_read(
        host,
        scope.org_id.as_deref(),
        scope.environment_id.as_deref(),
        Some(actor),
    )
}

/// Execute bounded exact conservation discovery (`MINE-CONS-1`) under caller scope and read authority.
#[utoipa::path(
    post,
    path = "/v1/mining:discover",
    operation_id = "discover_conservation",
    params(ScopeQuery),
    request_body = MiningDiscoverRequest,
    responses(
        (status = 200, description = "Suggested conservation candidate with full-window supporting records and counterexamples.", body = NornMiningDiscoverResponse),
        (status = 400, description = "Malformed window, coordinates, deltas, or anchors.", body = Refusal),
        (status = 403, description = "Scope or read authority denied.", body = Refusal),
        (status = 413, description = "Request body exceeded the host compute size limit.", body = Refusal),
        (status = 422, description = "No feasible nonzero anchored conservation candidate exists.", body = Refusal),
        (status = 500, description = "Host failure.", body = Refusal)
    )
)]
pub fn discover_conservation<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    request: &MiningDiscoverRequest,
) -> Result<NornMiningDiscoverResponse, Refusal> {
    let _epoch = authorize_mining(host, scope, actor)?;
    let mut coordinates = Vec::with_capacity(request.coordinates.len());
    for coord in &request.coordinates {
        let weight = match coord.weight {
            Some(rational) => rational.to_rational(&coord.id)?,
            None => Rational::new(1, 1).ok_or_else(|| Refusal::host("unit rational failed"))?,
        };
        coordinates.push(Coordinate {
            id: coord.id.clone(),
            scope: coord.scope.clone(),
            unit: UnitRef {
                system: parse_unit_system(&coord.unit_system)?,
                code: coord.unit_code.clone(),
            },
            weight,
            cell: None,
        });
    }
    let mut observations = Vec::with_capacity(request.observations.len());
    for flow in &request.observations {
        let mut delta = Vec::with_capacity(flow.delta.len());
        for value in &flow.delta {
            delta.push(value.to_rational(&flow.record)?);
        }
        observations.push(ObservedFlow {
            record: flow.record.clone(),
            delta,
        });
    }
    let mut anchors = Vec::with_capacity(request.anchors.len());
    for anchor in &request.anchors {
        anchors.push(match anchor {
            Some(value) => Some(value.to_rational("anchor")?),
            None => None,
        });
    }
    let suggestion = suggest_conservation(
        &request.window,
        &coordinates,
        &observations,
        request.training_records,
        &anchors,
    )
    .map_err(discovery_refusal)?;
    Ok(discovery_response(suggestion))
}

fn discovery_refusal(failure: Failure) -> Refusal {
    match failure {
        Failure::Malformed => Refusal::invalid("malformed conservation discovery request"),
        Failure::Unknown(detail) => Refusal::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "mining.conservation.no_candidate",
            "no feasible anchored conservation candidate was found",
            detail,
        )
        .with_category(RefusalCategory::Invalid),
        Failure::Unbalanced {
            writer,
            coordinate,
            residual,
            ..
        } => Refusal::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "mining.conservation.unbalanced",
            "conservation candidate failed balance check",
            format!(
                "record {writer} coordinate {coordinate} residual {}/{}",
                residual.numerator(),
                residual.denominator()
            ),
        )
        .with_category(RefusalCategory::Invalid),
        Failure::Aliased { code, .. } => Refusal::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "mining.conservation.aliased",
            "conservation coordinates alias the same cell",
            code,
        )
        .with_category(RefusalCategory::Invalid),
    }
}

fn discovery_response(suggestion: ConservationSuggestion) -> NornMiningDiscoverResponse {
    let status = match suggestion.status {
        SuggestionStatus::SuggestedNotAdmitted => "suggested_not_admitted".to_owned(),
    };
    let out_coords = suggestion
        .coordinates
        .into_iter()
        .map(|coord| MiningCandidateCoordinate {
            id: coord.id,
            scope: coord.scope,
            unit_system: unit_system_str(coord.unit.system).to_owned(),
            unit_code: coord.unit.code,
            weight: MiningRational::from_rational(coord.weight),
        })
        .collect();
    let counterexamples = suggestion
        .counterexamples
        .into_iter()
        .filter_map(|(record, failure)| match failure {
            Failure::Unbalanced {
                coordinate,
                residual,
                ..
            } => Some(MiningCounterexample {
                record,
                coordinate,
                residual: MiningRational::from_rational(residual),
            }),
            Failure::Malformed | Failure::Unknown(_) | Failure::Aliased { .. } => None,
        })
        .collect();

    NornMiningDiscoverResponse {
        format: "norn.mining.conservation/1".to_owned(),
        status,
        window: suggestion.window,
        coordinates: out_coords,
        training_records: suggestion.training_records,
        supporting_records: suggestion.supporting_records,
        counterexamples,
    }
}
