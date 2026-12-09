//! Canonical static route metadata table shared across `norn-api`,
//! `norn-cell-do`, and `norn-cell-rivet`.
//!
//! Centralizes HTTP method, path template matching, per-route request body
//! size limits, authorization policy markers, and scenario-exchange dispatch
//! capabilities so host routers and cell actors never drift on body caps or
//! pre-dispatch rules.

use crate::definition_staging::MAX_STAGE_PART_BYTES;

/// Default maximum request body size in bytes (64 KiB).
pub const DEFAULT_MAX_BODY_BYTES: usize = 65_536;

/// Maximum request body size for provisioning, definition plans/applies,
/// batch uploads, and Iceberg imports (1 MiB).
pub const PROVISION_MAX_BODY_BYTES: usize = 1_048_576;

/// Maximum request body size for governed optimization, multi-view SQL
/// composition, and hosted MCP calls that may carry optimization payloads
/// (2 MiB).
pub const LARGE_COMPUTE_MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

/// Maximum request body size for a single multipart definition staging part.
pub const STAGE_PART_MAX_BODY_BYTES: usize =
    MAX_STAGE_PART_BYTES.saturating_mul(6).saturating_add(1024);

/// Explicit authorization boundary marker for a route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthzPolicy {
    /// Cell requests require admission by the host gate and authorization by the cell PDP.
    CellAuthz,
    /// Unauthenticated runner liveness probe (`/healthz`).
    PublicHealth,
}

/// Whether a route may require the host's asynchronous scenario fork exchange.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScenarioExchange {
    /// Route never requires the scenario exchange.
    None,
    /// Route always dispatches through the scenario exchange.
    Always,
    /// Route dispatches through the scenario exchange when the authenticated
    /// MCP request body invokes a scenario-bearing tool.
    McpBody,
}

/// Metadata for a single canonical HTTP route template.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteMeta {
    /// Uppercase HTTP method (`GET`, `POST`, `PUT`, `DELETE`).
    pub method: &'static str,
    /// Path template supporting `{param}` single-segment wildcards,
    /// `{param}:suffix` action suffixes, and a trailing `/*` subtree match.
    pub template: &'static str,
    /// Maximum accepted request body size in bytes.
    pub max_body_bytes: usize,
    /// Explicit authorization boundary policy.
    pub authz: AuthzPolicy,
    /// Asynchronous scenario exchange requirement.
    pub scenario_exchange: ScenarioExchange,
}

/// Default limits and dispatch behavior for routes with no special requirements.
const DEFAULT_CELL_ROUTE: RouteMeta = RouteMeta {
    method: "",
    template: "",
    max_body_bytes: DEFAULT_MAX_BODY_BYTES,
    authz: AuthzPolicy::CellAuthz,
    scenario_exchange: ScenarioExchange::None,
};

/// Canonical static route metadata table.
///
/// Ordered from most-specific templates to wildcard subtrees; [`lookup`]
/// returns the first matching entry. The standalone upload worker has its own
/// ingress and does not consult the cell authorization policy.
pub const ROUTE_TABLE: &[RouteMeta] = &[
    RouteMeta {
        method: "GET",
        template: "/healthz",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::PublicHealth,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/optimize",
        max_body_bytes: LARGE_COMPUTE_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/questions:compose",
        max_body_bytes: LARGE_COMPUTE_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/intelligence/{compiler}",
        max_body_bytes: LARGE_COMPUTE_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/intelligence/ocel/discover",
        max_body_bytes: LARGE_COMPUTE_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/intelligence/replay/diff",
        max_body_bytes: LARGE_COMPUTE_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/science/{op}",
        max_body_bytes: LARGE_COMPUTE_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/entities:resolve",
        max_body_bytes: LARGE_COMPUTE_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/mining:discover",
        max_body_bytes: LARGE_COMPUTE_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/mcp",
        max_body_bytes: LARGE_COMPUTE_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::McpBody,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/uploads/{id}:ingest-batch",
        max_body_bytes: PROVISION_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/cell:provision",
        max_body_bytes: PROVISION_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/cell/definitions:plan",
        max_body_bytes: PROVISION_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/cell/definitions:apply",
        max_body_bytes: PROVISION_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "PUT",
        template: "/v1/definitions:stage/{stageId}/parts/{index}",
        max_body_bytes: STAGE_PART_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/datasets/{type}:iceberg",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/datasets:import-iceberg",
        max_body_bytes: PROVISION_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/transparency/checkpoint",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/transparency/inclusion",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/transparency/consistency",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/connections/{id}/credentials",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "PUT",
        template: "/v1/connections/{id}/credentials",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "DELETE",
        template: "/v1/connections/{id}/credentials",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/connections/{id}/oauth:start",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/connections/oauth:callback",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/connections/{id}/oauth:complete",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::None,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/scenarios:fork",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::Always,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/scenarios/{scenarioId}:diff",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::Always,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/scenarios/{scenarioId}:discard",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::Always,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/scenarios/{scenarioId}/*",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::Always,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/scenarios/{scenarioId}/intelligence/{compiler}",
        max_body_bytes: LARGE_COMPUTE_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::Always,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/scenarios/{scenarioId}/science/{op}",
        max_body_bytes: LARGE_COMPUTE_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::Always,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/scenarios/{scenarioId}/entities:resolve",
        max_body_bytes: LARGE_COMPUTE_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::Always,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/scenarios/{scenarioId}/mining:discover",
        max_body_bytes: LARGE_COMPUTE_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::Always,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/scenarios/{scenarioId}/*",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        scenario_exchange: ScenarioExchange::Always,
    },
    RouteMeta {
        method: "DELETE",
        template: "/v1/definitions:stage/{stageId}:abort",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/access",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/actions",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/datasets/{type}/rows/{row}:lineage",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/decisions",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/decisions:requested",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/definitions",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/definitions/{id}",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/definitions:list",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/definitions:stage/{stageId}",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/inbox",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/objects/{type}",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/objects/{type}/{id}",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/objects/{type}/{id}/findings",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/objects/{type}/{id}/history",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/objects/{type}/{id}/lineage",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/objects/{type}/{id}/links",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/objects/{type}:export",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/objects/{type}:facets",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/objects/{type}:profile",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/objects/{type}:quarantined",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/questions/{question}/answer",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/questions/{question}/trace",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/questions:catalog",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/questions:metrics",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/runs/{id}",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/scenarios",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/scenarios/{scenarioId}",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/subscribe",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/transforms/{transform}/plan",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/transforms/{transform}/rows",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "GET",
        template: "/v1/transforms/{transform}/rows/{row}/lineage",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/access:decide",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/actions/{actionId}",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v2/actions/{actionId}/capability",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v2/actions/{actionId}/preflight",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v2/actions/{actionId}",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v2/actions/{actionId}/definitions",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v2/actions/{actionId}/snapshot",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/batches",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/datasets:load",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/decisions/{id}:decide",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/definitions/{id}:retire",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/definitions:admit",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/definitions:install",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/definitions:stage",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/definitions:stage/{stageId}:admit",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/definitions:stage/{stageId}:install",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/guard/{id}:restore",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/guard:prompt",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/objects/{type}/{id}/reveal",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/observations:load",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/process",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/questions:evaluate",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/questions:trace",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/runs",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/scenarios/{scenarioId}:propose",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/sources/{id}:sync",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/transforms/{transform}:refresh",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/transforms:compile",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/uploads/{id}:complete",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/uploads/{id}:define",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/uploads/{id}:load",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/uploads:begin",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
    RouteMeta {
        method: "POST",
        template: "/v1/uploads:read",
        authz: AuthzPolicy::CellAuthz,
        ..DEFAULT_CELL_ROUTE
    },
];

/// Look up the first matching [`RouteMeta`] entry for `method` and `path`.
#[must_use]
pub fn lookup(method: &str, path: &str) -> Option<&'static RouteMeta> {
    ROUTE_TABLE
        .iter()
        .find(|entry| entry.method == method && template_matches(entry.template, path))
}

/// Maximum accepted request body size in bytes for `method` and `path`.
#[must_use]
pub fn max_body_bytes(method: &str, path: &str) -> usize {
    lookup(method, path).map_or(DEFAULT_MAX_BODY_BYTES, |entry| entry.max_body_bytes)
}

/// Scenario-exchange capability for `method` and `path`.
#[must_use]
pub fn scenario_exchange(method: &str, path: &str) -> ScenarioExchange {
    lookup(method, path).map_or(ScenarioExchange::None, |entry| entry.scenario_exchange)
}

/// Authorization policy marker for `method` and `path`.
#[must_use]
pub fn authz_policy(method: &str, path: &str) -> AuthzPolicy {
    lookup(method, path).map_or(AuthzPolicy::CellAuthz, |entry| entry.authz)
}

/// Whether `method` and `path` name the unauthenticated health probe.
#[must_use]
pub fn is_public_health(method: &str, path: &str) -> bool {
    authz_policy(method, path) == AuthzPolicy::PublicHealth
}

fn segment_matches(template_seg: &str, actual_seg: &str) -> bool {
    if actual_seg.is_empty() {
        return false;
    }
    if let Some(rest) = template_seg.strip_prefix('{')
        && let Some((_param, suffix)) = rest.split_once('}')
    {
        if suffix.is_empty() {
            return true;
        }
        return actual_seg
            .strip_suffix(suffix)
            .is_some_and(|prefix| !prefix.is_empty());
    }
    template_seg == actual_seg
}

/// Match `path` against `template` supporting `{param}`, `{param}:suffix`,
/// and trailing `/*` subtree wildcards.
#[must_use]
pub fn template_matches(template: &str, path: &str) -> bool {
    let mut t_segs = template.split('/');
    let mut p_segs = path.split('/');
    loop {
        match (t_segs.next(), p_segs.next()) {
            (Some("*"), Some(actual)) => {
                return !actual.is_empty() || p_segs.next().is_some();
            }
            (Some(t), Some(p)) => {
                if t.is_empty() && p.is_empty() {
                    continue;
                }
                if !segment_matches(t, p) {
                    return false;
                }
            }
            (None, None) => return true,
            (Some(_), None) | (None, Some(_)) => return false,
        }
    }
}
