pub const DEFAULT_MAX_BODY_BYTES: usize = 65_536;

pub const PROVISION_MAX_BODY_BYTES: usize = 1_048_576;

pub const DEFINITION_CHANGE_MAX_BODY_BYTES: usize = 8 * 1024 * 1024;

pub const LARGE_COMPUTE_MAX_BODY_BYTES: usize = 2 * 1024 * 1024;

pub const DISAGGREGATED_BULK_MAX_BODY_BYTES: usize = 33_554_432;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthzPolicy {
    CellAuthz,
    PublicHealth,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteEffect {
    Reads,
    Commits,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RouteMeta {
    pub method: &'static str,
    pub template: &'static str,
    pub max_body_bytes: usize,
    pub authz: AuthzPolicy,
    pub effect: RouteEffect,
}

pub const ROUTE_TABLE: &[RouteMeta] = &[
    RouteMeta {
        method: "POST",
        template: "/v1/guest/proposals:preflight",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/guest/proposals",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/guest/proposals:review",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/guest/proposals:publish",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/guest/access",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/guest/audit",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/guest/grants",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/guest/evidence",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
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
        template: "/v2/actions/{actionId}/apply-capacity",
        max_body_bytes: crate::actions::MAX_ACTION_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "POST",
        template: "/v2/actions/{actionId}/accept-review",
        max_body_bytes: crate::actions::MAX_ACTION_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "POST",
        template: "/v2/actions/{actionId}/open-review",
        max_body_bytes: crate::actions::MAX_ACTION_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "POST",
        template: "/v2/actions/{actionId}/review",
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
        max_body_bytes: DEFINITION_CHANGE_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/cell/definitions:apply",
        max_body_bytes: DEFINITION_CHANGE_MAX_BODY_BYTES,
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
        template: "/v1/drive/item",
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
        template: "/v1/cell/timers",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/activity",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/objects/{type}/{id}/lineage",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "GET",
        template: "/v1/objects/{type}/{id}/text/{field}",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/objects/{type}/{id}/text/{field}",
        max_body_bytes: crate::actions::MAX_ACTION_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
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
        template: "/v1/views/reveal",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/views/{viewId}/lookup",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/views/{viewId}/decision",
        max_body_bytes: crate::actions::MAX_ACTION_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
    },
    RouteMeta {
        method: "POST",
        template: "/v1/goals/{goalId}/evaluate",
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
        template: "/v2/agents/register",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "POST",
        template: "/v2/agents/revoke",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "POST",
        template: "/v2/agents/leases/claim",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "POST",
        template: "/v2/agents/leases/renew",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "POST",
        template: "/v2/agents/leases/handoff",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "POST",
        template: "/v2/agents/wakes/fail",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "POST",
        template: "/v2/agents/leases/release",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "POST",
        template: "/v2/agents/wakes",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "POST",
        template: "/v2/agents/proposals",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Commits,
    },
    RouteMeta {
        method: "GET",
        template: "/v2/agents/status",
        max_body_bytes: DEFAULT_MAX_BODY_BYTES,
        authz: AuthzPolicy::CellAuthz,
        effect: RouteEffect::Reads,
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

#[must_use]
pub fn lookup(method: &str, path: &str) -> Option<&'static RouteMeta> {
    ROUTE_TABLE
        .iter()
        .find(|entry| entry.method == method && template_matches(entry.template, path))
}

#[must_use]
pub fn max_body_bytes(method: &str, path: &str) -> usize {
    lookup(method, path).map_or(DEFAULT_MAX_BODY_BYTES, |entry| entry.max_body_bytes)
}

#[must_use]
pub fn http_body_bytes(method: &str, path: &str) -> usize {
    let Some(route) = lookup(method, path) else {
        return DEFAULT_MAX_BODY_BYTES;
    };
    if matches!(
        route.template,
        "/v1/cell/definitions:plan" | "/v1/cell/definitions:apply"
    ) {
        route.max_body_bytes
    } else {
        route.max_body_bytes.min(LARGE_COMPUTE_MAX_BODY_BYTES)
    }
}

#[must_use]
pub fn authz_policy(method: &str, path: &str) -> AuthzPolicy {
    lookup(method, path).map_or(AuthzPolicy::CellAuthz, |entry| entry.authz)
}

#[must_use]
pub fn effect(method: &str, path: &str) -> Option<RouteEffect> {
    lookup(method, path).map(|entry| entry.effect)
}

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

#[cfg(test)]
mod tests {
    use super::{
        DEFINITION_CHANGE_MAX_BODY_BYTES, PROVISION_MAX_BODY_BYTES, http_body_bytes, max_body_bytes,
    };

    #[test]
    fn definition_changes_have_a_route_specific_http_bound() {
        for path in ["/v1/cell/definitions:plan", "/v1/cell/definitions:apply"] {
            assert_eq!(
                max_body_bytes("POST", path),
                DEFINITION_CHANGE_MAX_BODY_BYTES
            );
            assert_eq!(
                http_body_bytes("POST", path),
                DEFINITION_CHANGE_MAX_BODY_BYTES
            );
        }
        assert_eq!(
            max_body_bytes("POST", "/v1/cell:provision"),
            PROVISION_MAX_BODY_BYTES
        );
        assert_eq!(
            http_body_bytes("POST", "/v1/cell:provision"),
            PROVISION_MAX_BODY_BYTES
        );
        assert_eq!(
            http_body_bytes("POST", "/v2/actions/example.run"),
            crate::actions::MAX_ACTION_BODY_BYTES
        );
        assert_eq!(
            http_body_bytes("POST", "/v1/cell/definitions:plan/extra"),
            super::DEFAULT_MAX_BODY_BYTES
        );
        assert_eq!(
            http_body_bytes("GET", "/v1/cell/definitions:plan"),
            super::DEFAULT_MAX_BODY_BYTES
        );
        assert_eq!(
            http_body_bytes("POST", "/v2/analytics/segments"),
            super::LARGE_COMPUTE_MAX_BODY_BYTES
        );
    }
}
