use serde::Deserialize;
use utoipa::IntoParams;

/// Explicit scope and result coordinates; these select evidence and grant no access.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TraceQuery {
    /// The organization and environment of the answer.
    #[serde(flatten)]
    pub scope: TraceScope,
    /// The bucket and lineage handle to trace.
    #[serde(flatten)]
    pub target: TraceBucket,
    /// The coordinates of a previously returned answer.
    #[serde(flatten)]
    pub replay: TraceReplay,
}

impl IntoParams for TraceQuery {
    fn into_params(
        location: impl Fn() -> Option<utoipa::openapi::path::ParameterIn>,
    ) -> Vec<utoipa::openapi::path::Parameter> {
        let mut params = TraceScope::into_params(&location);
        params.extend(TraceBucket::into_params(&location));
        params.extend(TraceReplay::into_params(location));
        params
    }
}

/// Physical scope of the answer.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct TraceScope {
    /// Organization, matched against physical scope.
    #[param(required = true, nullable = false)]
    pub org_id: Option<String>,
    /// Environment, matched against physical scope.
    #[param(required = true, nullable = false)]
    pub environment_id: Option<String>,
}

/// Coordinates of the exact result bucket.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct TraceBucket {
    /// The `lineageRef` handle a complete exact answer returned (keyed).
    #[param(required = true, nullable = false)]
    pub lineage_ref: Option<String>,
    /// Canonical bucket key from that result.
    #[param(required = true, nullable = false)]
    pub bucket: Option<String>,
}

/// The answer's coordinates for an optional historical replay.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
#[into_params(parameter_in = Query, rename_all = "camelCase")]
pub struct TraceReplay {
    /// The answer's `knownAsOf`, with `nowMs`: trace the answer as it was
    /// given, even after the cell has committed since. Without them the
    /// trace is of the cell's current answer.
    pub known_as_of: Option<u64>,
    /// The answer's `nowMs`, with `knownAsOf`.
    pub now_ms: Option<u64>,
}
