//! Hosted dispatch for `POST /v1/intelligence/ocel/discover` and
//! `POST /v1/intelligence/replay/diff`: definition read admission precedes the
//! body size check, parsing and the marking reveal check, so a caller without
//! read authority is refused 403 whatever the body holds.

use norn_api::host::DevHost;
use norn_api::intelligence_routes::IntelligenceSnapshot;
use norn_api::process_mining_routes::{
    NornProcessMiningResponse, OcelDiscoverRequest, PROCESS_MINING_FORMAT, ProcessMiningRoute,
    ReplayDiffRequest, authorize_process_mining,
};
use norn_api::refusal::Refusal;
use norn_api::scope::ScopeQuery;
use norn_cell::engine::SqlEngine;
use norn_projections::intelligence::ocel_trace::{
    CellActionTrace, ConformanceModel, discover, replay_diff,
};
use norn_projections::intelligence::{Receipt, Snapshot};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::intelligence::{check_body_size, default_snapshot, map_intelligence_error};

fn parse_body<T: DeserializeOwned>(body: &str, route: ProcessMiningRoute) -> Result<T, Refusal> {
    serde_json::from_str(body).map_err(|error| {
        Refusal::invalid(format!(
            "the body is not a valid {} request: {error}",
            route.path()
        ))
    })
}

fn traces(values: Vec<Value>) -> Result<Vec<CellActionTrace>, Refusal> {
    values
        .into_iter()
        .map(serde_json::from_value)
        .collect::<Result<_, _>>()
        .map_err(|error| Refusal::invalid(format!("invalid Cell action trace: {error}")))
}

fn model(value: Option<Value>) -> Result<ConformanceModel, Refusal> {
    let Some(value) = value else {
        return Ok(ConformanceModel::default());
    };
    serde_json::from_value(value)
        .map_err(|error| Refusal::invalid(format!("invalid conformance model: {error}")))
}

fn snapshot<E: SqlEngine>(
    host: &DevHost<E>,
    pinned: Option<IntelligenceSnapshot>,
) -> Result<Snapshot, Refusal> {
    match pinned {
        Some(pinned) => Ok(Snapshot {
            sequence: pinned.sequence,
            definition_sha256: pinned.definition_sha256,
        }),
        None => default_snapshot(host),
    }
}

fn wrap<T: Serialize>(
    route: ProcessMiningRoute,
    receipt: Receipt<T>,
) -> Result<NornProcessMiningResponse, Refusal> {
    Ok(NornProcessMiningResponse {
        format: PROCESS_MINING_FORMAT.to_owned(),
        route,
        evidence: serde_json::to_value(&receipt.evidence).map_err(Refusal::host)?,
        snapshot: IntelligenceSnapshot {
            sequence: receipt.snapshot.sequence,
            definition_sha256: receipt.snapshot.definition_sha256,
        },
        input_sha256: receipt.input_sha256,
        receipt_sha256: receipt.receipt_sha256,
    })
}

pub(super) fn run<E: SqlEngine>(
    host: &DevHost<E>,
    scope: &ScopeQuery,
    actor: Option<&str>,
    route: ProcessMiningRoute,
    (body, max_bytes): (&str, usize),
) -> Result<NornProcessMiningResponse, Refusal> {
    let reader = authorize_process_mining(host, scope, actor)?;
    check_body_size(body, max_bytes)?;
    match route {
        ProcessMiningRoute::OcelDiscover => {
            let request: OcelDiscoverRequest = parse_body(body, route)?;
            let admission = reader.clear(host, &[request.traces.as_slice()])?;
            let snapshot = snapshot(host, request.snapshot)?;
            let (traces, model) = (traces(request.traces)?, model(request.model)?);
            let receipt = discover(&snapshot, &traces, &model, &admission.clearance)
                .map_err(map_intelligence_error)?;
            drop(admission);
            wrap(route, receipt)
        }
        ProcessMiningRoute::ReplayDiff => {
            let request: ReplayDiffRequest = parse_body(body, route)?;
            let slices: [&[Value]; 2] = [&request.baseline, &request.counterfactual];
            let admission = reader.clear(host, &slices)?;
            let snapshot = snapshot(host, request.snapshot)?;
            let baseline = traces(request.baseline)?;
            let counterfactual = traces(request.counterfactual)?;
            let model = model(request.model)?;
            let receipt = replay_diff(
                &snapshot,
                &baseline,
                &counterfactual,
                &model,
                &admission.clearance,
            )
            .map_err(map_intelligence_error)?;
            drop(admission);
            wrap(route, receipt)
        }
    }
}
