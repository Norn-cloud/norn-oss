//! Canonical static route metadata table shared across transports.

/// Default maximum request body size in bytes (64 KiB).
pub const DEFAULT_MAX_BODY_BYTES: usize = 65_536;

/// Maximum request body size for provisioning and definition plans/applies (1 MiB).
pub const PROVISION_MAX_BODY_BYTES: usize = 1_048_576;

/// Maximum request body size for large compute and MCP payloads (2 MiB).
pub const LARGE_COMPUTE_MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

/// Maximum request body size for bulk disaggregated analytics, search, and Git payloads (32 MiB).
pub const DISAGGREGATED_BULK_MAX_BODY_BYTES: usize = 33_554_432;

/// Explicit authorization boundary marker for a route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthzPolicy {
    /// Cell requests require admission by the host gate and authorization by the cell PDP.
    CellAuthz,
    /// Unauthenticated runner liveness/readiness probe (`/healthz`, `/readyz`).
    PublicHealth,
}

/// Whether a route may change durable state the cell or its host keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteEffect {
    /// Answers from state without changing it.
    Reads,
    /// May commit to the cell or change state the host keeps for it.
    Commits,
}

/// Metadata for a single canonical HTTP route template.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteMeta {
    /// Uppercase HTTP method (`GET`, `POST`, `PUT`, `DELETE`).
    pub method: &'static str,
    /// Path template supporting `{param}`, `{param}:suffix`, and trailing `/*`.
    pub template: &'static str,
    /// Maximum accepted request body size in bytes.
    pub max_body_bytes: usize,
    /// Explicit authorization boundary policy.
    pub authz: AuthzPolicy,
    /// Whether the route may change durable state.
    pub effect: RouteEffect,
}

/// Canonical static route metadata table for the unified v2 host.
pub const ROUTE_TABLE: &[RouteMeta] = &[
    RouteMeta {
        method: "GET",
        template: "/healthz",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::PublicHealth,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "GET",
        template: "/readyz",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::PublicHealth,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/v2/actions/{actionId}/capability",
        max_body_bytes: crate::actions::MAX_ACTION_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/v2/actions/{actionId}/preflight",
        max_body_bytes: crate::actions::MAX_ACTION_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/v2/actions/{actionId}/definitions",
        max_body_bytes: crate::actions::MAX_ACTION_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/v2/actions/{actionId}/snapshot",
        max_body_bytes: crate::actions::MAX_ACTION_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/v2/actions/{actionId}",
        max_body_bytes: crate::actions::MAX_ACTION_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/cell:provision",
        max_body_bytes: PROVISION_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/cell/definitions:plan",
        max_body_bytes: PROVISION_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/cell/definitions:apply",
        max_body_bytes: PROVISION_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/definitions",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/defs",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/objects/{type}",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/objects/{type}/{id}",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/objects/{type}/{id}:reveal",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/objects/{type}/{id}/reveal",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/views/{viewId}",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/issues/report",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/issues",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/issues/{id}",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/labels",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/subscribe",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/mcp",
        max_body_bytes: LARGE_COMPUTE_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/openapi.json",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "GET",
        template: "/v2/analytics/manifest",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/v2/analytics/segments",
        max_body_bytes: DISAGGREGATED_BULK_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "POST",
        template: "/v2/analytics/range",
        max_body_bytes: LARGE_COMPUTE_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/v2/analytics/gc",
        max_body_bytes: LARGE_COMPUTE_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "POST",
        template: "/v2/search/index",
        max_body_bytes: DISAGGREGATED_BULK_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "POST",
        template: "/v2/search/query",
        max_body_bytes: LARGE_COMPUTE_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/v2/search/compact",
        max_body_bytes: LARGE_COMPUTE_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "GET",
        template: "/v2/search/manifest",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "GET",
        template: "/git/{org}/{env}/{repo}/info/refs",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/git/{org}/{env}/{repo}/git-upload-pack",
        max_body_bytes: LARGE_COMPUTE_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/git/{org}/{env}/{repo}/git-receive-pack",
        max_body_bytes: DISAGGREGATED_BULK_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "POST",
        template: "/git/{org}/{env}/{repo}/compact",
        max_body_bytes: LARGE_COMPUTE_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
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

/// Authorization policy marker for `method` and `path`.
#[must_use]
pub fn authz_policy(method: &str, path: &str) -> AuthzPolicy {
    lookup(method, path).map_or(AuthzPolicy::CellAuthz, |entry| entry.authz)
}

/// The declared effect of the route `method` and `path` name, if any.
#[must_use]
pub fn effect(method: &str, path: &str) -> Option<RouteEffect> {
    lookup(method, path).map(|entry| entry.effect)
}

/// Whether `method` and `path` name an unauthenticated health probe.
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
