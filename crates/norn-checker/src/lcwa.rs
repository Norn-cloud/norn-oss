#![doc = " Static local closed-world assumption (LCWA) checks over an"]
#![doc = " [`LcwaPolicySpec`], bridged with an optional [`OwaClaimGraph`]."]
#![doc = ""]
#![doc = " An object type no connector covers is native and closed by construction."]
#![doc = " A federated type is open when any connector covers it as `open` or"]
#![doc = " `partial`; a property is open when its [`PropertyClosure`] says so. Over an"]
#![doc = " open slice one witness still proves `exists`, but `not exists`, `forall`,"]
#![doc = " `count` and `sum` can only answer `Unknown`. A question must either handle"]
#![doc = " that `Unknown` or answer `known_only`, and a write law must declare its"]
#![doc = " [`UnknownPolicy`]; otherwise the read silently assumes a closed world."]

use std::collections::{BTreeMap, BTreeSet};

pub use norn_ir::v2::closure::{
    ClosureMode, CompletenessEnvelope, ConnectorCoverage, KleeneVal, LcwaPolicySpec,
    PropertyClosure, QueryClosurePolicy, UnknownPolicy, UnknownReason,
};
pub use norn_ir::v2::owa::OwaClaimGraph;

#[doc = " A federated connector without the envelope its mode needs."]
pub const MISSING_ENVELOPE: &str = "lcwa.connector.missing_envelope";
#[doc = " A completeness envelope that is stale the moment it is read."]
pub const ZERO_MAX_LAG: &str = "lcwa.connector.zero_max_lag";
#[doc = " The same connector coverage or property closure declared twice."]
pub const DUPLICATE_CLOSURE: &str = "lcwa.declaration.duplicate_closure";
#[doc = " A strict question folds an open slice without handling `Unknown`."]
pub const SILENT_CWA_OVER_OPEN: &str = "lcwa.query.silent_cwa_over_open";
#[doc = " A `known_only` question over an open slice; its answers carry their scope."]
pub const KNOWN_ONLY_SCOPE: &str = "lcwa.query.known_only_scope";
#[doc = " A write law folds an open slice without an [`UnknownPolicy`]."]
pub const UNHANDLED_UNKNOWN: &str = "lcwa.law.unhandled_unknown";

#[doc = " How a consumer reads a slice."]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LcwaQueryOp {
    Exists,
    ForAll,
    NotExists,
    Count,
    Sum,
    FieldRead,
}

impl LcwaQueryOp {
    #[doc = " Whether the answer depends on every row being observed."]
    #[must_use]
    pub const fn needs_closure(self) -> bool {
        match self {
            Self::ForAll | Self::NotExists | Self::Count | Self::Sum => true,
            Self::Exists | Self::FieldRead => false,
        }
    }
}

#[doc = " One read of an object type, or of one of its properties."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LcwaRead {
    pub op: LcwaQueryOp,
    pub object_type: String,
    pub property: Option<String>,
}

#[doc = " What reads a slice."]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LcwaConsumerKind {
    #[doc = " A question; `handles_unknown` when its answer type admits `Unknown`."]
    Question { handles_unknown: bool },
    #[doc = " A write law guarding commits."]
    WriteLaw,
}

#[doc = " One question or write law and the reads it makes."]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LcwaConsumer {
    pub id: String,
    pub kind: LcwaConsumerKind,
    pub reads: Vec<LcwaRead>,
}

#[doc = " A closure policy and the consumers checked against it."]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LcwaCheckInput {
    pub policy: LcwaPolicySpec,
    pub consumers: Vec<LcwaConsumer>,
}

#[doc = " One LCWA finding: a registered code, the connector, question or law it"]
#[doc = " concerns, the slice, and why that slice can be `Unknown`."]
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct LcwaFinding {
    pub code: &'static str,
    pub subject: String,
    pub object_type: String,
    pub property: Option<String>,
    pub reason: Option<UnknownReason>,
}

impl LcwaFinding {
    fn new(code: &'static str, subject: &str, object_type: &str, property: Option<&str>) -> Self {
        Self {
            code,
            subject: subject.to_owned(),
            object_type: object_type.to_owned(),
            property: property.map(str::to_owned),
            reason: None,
        }
    }
}

#[doc = " Lower a slice's declared [`ClosureMode`] when an [`OwaClaimGraph`] holds"]
#[doc = " any unresolved `Contradicts` edge touching `subject_type`."]
#[doc = ""]
#[doc = " An unresolved contradiction invalidates closed-world completeness on that"]
#[doc = " slice, downgrading [`ClosureMode::Closed`] to [`ClosureMode::Partial`] so"]
#[doc = " write laws and aggregates must handle `Unknown` under [`UnknownPolicy`]"]
#[doc = " instead of silently assuming a closed world."]
#[must_use]
pub fn effective_closure_with_owa(
    declared: ClosureMode,
    graph: &OwaClaimGraph,
    subject_type: &str,
) -> ClosureMode {
    match declared {
        ClosureMode::Closed if graph.has_unresolved_contradiction_for(subject_type) => {
            ClosureMode::Partial
        }
        ClosureMode::Closed => ClosureMode::Closed,
        ClosureMode::Partial => ClosureMode::Partial,
        ClosureMode::Open => ClosureMode::Open,
    }
}

#[doc = " Compute the effective [`ClosureMode`] and optional [`UnknownReason`] for"]
#[doc = " `object_type` under `policy` and an optional [`OwaClaimGraph`]."]
#[must_use]
pub fn slice_closure_status(
    policy: &LcwaPolicySpec,
    graph: Option<&OwaClaimGraph>,
    object_type: &str,
) -> (ClosureMode, Option<UnknownReason>) {
    slice_closure_status_at(policy, graph, object_type, None, None)
}

fn check_closed_connector_envelope(
    coverage: &ConnectorCoverage,
    now_ms: Option<u64>,
    observed_watermarks_ms: Option<&BTreeMap<String, u64>>,
    mode: &mut ClosureMode,
    incomplete: &mut bool,
    stale: &mut bool,
) {
    match coverage.envelope.as_ref() {
        None => {
            if *mode == ClosureMode::Closed {
                *mode = ClosureMode::Partial;
            }
            *incomplete = true;
        }
        Some(env)
            if env
                .filter_expr
                .as_deref()
                .is_some_and(|filter| !filter.trim().is_empty()) =>
        {
            if *mode == ClosureMode::Closed {
                *mode = ClosureMode::Partial;
            }
            *incomplete = true;
        }
        Some(env) if env.max_lag_ms == 0 => {
            if *mode == ClosureMode::Closed {
                *mode = ClosureMode::Partial;
            }
            *stale = true;
        }
        Some(env) => {
            if let Some(now) = now_ms {
                let observed = observed_watermarks_ms.and_then(|map| {
                    map.get(&coverage.connector_id)
                        .or_else(|| map.get(&coverage.object_type))
                        .copied()
                });
                if observed.is_none_or(|wm| now.saturating_sub(wm) > env.max_lag_ms) {
                    if *mode == ClosureMode::Closed {
                        *mode = ClosureMode::Partial;
                    }
                    *stale = true;
                }
            }
        }
    }
}

#[doc = " Compute the effective [`ClosureMode`] and optional [`UnknownReason`] for"]
#[doc = " `object_type` under `policy`, an optional [`OwaClaimGraph`], and optional"]
#[doc = " watermark freshness inputs (`now_ms` and `observed_watermarks_ms`, keyed by"]
#[doc = " `connector_id` first and falling back to `object_type`)."]
#[doc = ""]
#[doc = " When `now_ms` is provided and a `Closed` connector declares"]
#[doc = " `max_lag_ms > 0`, a verified watermark must exist and satisfy"]
#[doc = " `now_ms.saturating_sub(watermark) <= max_lag_ms`; stale or missing"]
#[doc = " watermarks downgrade [`ClosureMode::Closed`] to [`ClosureMode::Partial`]"]
#[doc = " with [`UnknownReason::StaleWatermark`]."]
#[must_use]
pub fn slice_closure_status_at(
    policy: &LcwaPolicySpec,
    graph: Option<&OwaClaimGraph>,
    object_type: &str,
    now_ms: Option<u64>,
    observed_watermarks_ms: Option<&BTreeMap<String, u64>>,
) -> (ClosureMode, Option<UnknownReason>) {
    let mut mode = ClosureMode::Closed;
    let mut incomplete = false;
    let mut stale = false;

    for coverage in policy
        .connectors
        .iter()
        .filter(|coverage| coverage.object_type == object_type)
    {
        match coverage.mode {
            ClosureMode::Open => {
                mode = ClosureMode::Open;
                incomplete = true;
            }
            ClosureMode::Partial => {
                if mode != ClosureMode::Open {
                    mode = ClosureMode::Partial;
                }
                incomplete = true;
            }
            ClosureMode::Closed => check_closed_connector_envelope(
                coverage,
                now_ms,
                observed_watermarks_ms,
                &mut mode,
                &mut incomplete,
                &mut stale,
            ),
        }
    }

    if let Some(graph) = graph {
        let downgraded = effective_closure_with_owa(mode, graph, object_type);
        if downgraded != mode {
            mode = downgraded;
            incomplete = true;
        }
    }

    let reason = if incomplete {
        Some(UnknownReason::IncompleteScope)
    } else if stale {
        Some(UnknownReason::StaleWatermark)
    } else {
        None
    };
    (mode, reason)
}

#[doc = " Check every connector, property closure and consumer read; findings are"]
#[doc = " sorted and deduplicated."]
#[must_use]
pub fn check_lcwa(input: &LcwaCheckInput) -> Vec<LcwaFinding> {
    check_lcwa_inner(input, None)
}

#[doc = " Check every connector, property closure, and consumer read while bridging"]
#[doc = " unresolved OWA `Contradicts` edges from `graph` into LCWA closure modes."]
#[must_use]
pub fn check_lcwa_with_owa(input: &LcwaCheckInput, graph: &OwaClaimGraph) -> Vec<LcwaFinding> {
    check_lcwa_inner(input, Some(graph))
}

fn check_lcwa_inner(input: &LcwaCheckInput, graph: Option<&OwaClaimGraph>) -> Vec<LcwaFinding> {
    let policy = &input.policy;
    let mut findings = BTreeSet::new();
    check_connectors(&policy.connectors, &mut findings);
    let mut seen = BTreeSet::new();
    for closure in &policy.properties {
        if !seen.insert((closure.object_type.as_str(), closure.property.as_str())) {
            findings.insert(LcwaFinding::new(
                DUPLICATE_CLOSURE,
                &closure.object_type,
                &closure.object_type,
                Some(&closure.property),
            ));
        }
    }
    for consumer in &input.consumers {
        for read in &consumer.reads {
            if read.op.needs_closure()
                && let Some(reason) = open_reason(policy, read, graph)
                && let Some(code) = consumer_code(policy, consumer)
            {
                findings.insert(LcwaFinding {
                    reason: Some(reason),
                    ..LcwaFinding::new(
                        code,
                        &consumer.id,
                        &read.object_type,
                        read.property.as_deref(),
                    )
                });
            }
        }
    }
    findings.into_iter().collect()
}

fn check_connectors(connectors: &[ConnectorCoverage], findings: &mut BTreeSet<LcwaFinding>) {
    let mut seen = BTreeSet::new();
    for coverage in connectors {
        let at = |code: &'static str| {
            LcwaFinding::new(code, &coverage.connector_id, &coverage.object_type, None)
        };
        if !seen.insert((
            coverage.connector_id.as_str(),
            coverage.object_type.as_str(),
        )) {
            findings.insert(at(DUPLICATE_CLOSURE));
        }
        let envelope = coverage.envelope.as_ref();
        let missing = match coverage.mode {
            ClosureMode::Closed => envelope.is_none(),
            ClosureMode::Partial => envelope
                .is_some_and(|e| e.filter_expr.as_deref().is_none_or(|f| f.trim().is_empty())),
            ClosureMode::Open => false,
        };
        if missing {
            findings.insert(at(MISSING_ENVELOPE));
        }
        if envelope.is_some_and(|e| e.max_lag_ms == 0) {
            findings.insert(at(ZERO_MAX_LAG));
        }
    }
}

fn open_reason(
    policy: &LcwaPolicySpec,
    read: &LcwaRead,
    graph: Option<&OwaClaimGraph>,
) -> Option<UnknownReason> {
    let open = |mode: ClosureMode| matches!(mode, ClosureMode::Open | ClosureMode::Partial);
    let property_open = read.property.as_deref().is_some_and(|property| {
        policy
            .properties
            .iter()
            .any(|c| c.object_type == read.object_type && c.property == property && open(c.mode))
    });
    if property_open {
        return Some(UnknownReason::OpenProperty);
    }
    slice_closure_status(policy, graph, &read.object_type).1
}

fn consumer_code(policy: &LcwaPolicySpec, consumer: &LcwaConsumer) -> Option<&'static str> {
    match consumer.kind {
        LcwaConsumerKind::WriteLaw => {
            (!policy.law_policies.contains_key(&consumer.id)).then_some(UNHANDLED_UNKNOWN)
        }
        LcwaConsumerKind::Question { handles_unknown } => {
            match policy.query_policies.get(&consumer.id).copied() {
                Some(QueryClosurePolicy::KnownOnly) => Some(KNOWN_ONLY_SCOPE),
                Some(QueryClosurePolicy::Strict) | None => {
                    (!handles_unknown).then_some(SILENT_CWA_OVER_OPEN)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use norn_ir::v2::owa::{OwaClaim, OwaEdge, OwaEdgeKind};
    use norn_ir::{RuntimeValue, SourceRecordRef, UtcTimestamp};

    fn claim(id: &str, subject_type: &str, value: &str) -> OwaClaim {
        OwaClaim {
            claim_id: id.to_owned(),
            subject_type: subject_type.to_owned(),
            subject_id: "ORD-1".to_owned(),
            predicate: "status".to_owned(),
            value: RuntimeValue::String(value.to_owned()),
            occurred_on: UtcTimestamp("2026-10-01T08:00:00Z".to_owned()),
            recorded_at: UtcTimestamp("2026-10-01T09:00:00Z".to_owned()),
            evidence_digest: format!("sha256:{id}"),
            source_ref: SourceRecordRef::new("erp", "Order/ORD-1"),
            confidence_bps: 9_000,
        }
    }

    fn edge(from: &str, to: &str, kind: OwaEdgeKind) -> OwaEdge {
        OwaEdge {
            from_claim_id: from.to_owned(),
            to_claim_id: to.to_owned(),
            kind,
            rationale: None,
            recorded_at: None,
        }
    }

    #[test]
    fn effective_closure_with_owa_downgrades_closed_slice_on_contradiction() {
        let mut graph = OwaClaimGraph {
            claims: vec![
                claim("c1", "commerce.Order", "approved"),
                claim("c2", "commerce.Order", "rejected"),
            ],
            edges: vec![edge("c1", "c2", OwaEdgeKind::Contradicts)],
        };

        assert_eq!(
            effective_closure_with_owa(ClosureMode::Closed, &graph, "commerce.Order"),
            ClosureMode::Partial
        );
        assert_eq!(
            effective_closure_with_owa(ClosureMode::Closed, &graph, "commerce.Customer"),
            ClosureMode::Closed
        );
        assert_eq!(
            effective_closure_with_owa(ClosureMode::Open, &graph, "commerce.Order"),
            ClosureMode::Open
        );
        assert_eq!(
            effective_closure_with_owa(ClosureMode::Partial, &graph, "commerce.Order"),
            ClosureMode::Partial
        );

        graph.claims.push(claim("c3", "commerce.Order", "approved"));
        graph.edges.push(edge("c3", "c2", OwaEdgeKind::Supersedes));
        assert_eq!(
            effective_closure_with_owa(ClosureMode::Closed, &graph, "commerce.Order"),
            ClosureMode::Closed
        );
    }

    #[test]
    fn check_lcwa_with_owa_enforces_unknown_policy_on_write_laws() {
        let graph = OwaClaimGraph {
            claims: vec![
                claim("c1", "commerce.Order", "paid"),
                claim("c2", "commerce.Order", "unpaid"),
            ],
            edges: vec![edge("c1", "c2", OwaEdgeKind::Contradicts)],
        };

        let mut input = LcwaCheckInput {
            policy: LcwaPolicySpec {
                connectors: vec![ConnectorCoverage {
                    connector_id: "erp".to_owned(),
                    object_type: "commerce.Order".to_owned(),
                    mode: ClosureMode::Closed,
                    envelope: Some(CompletenessEnvelope {
                        filter_expr: None,
                        max_lag_ms: 5_000,
                    }),
                }],
                ..LcwaPolicySpec::default()
            },
            consumers: vec![LcwaConsumer {
                id: "law.no_duplicate_settlement".to_owned(),
                kind: LcwaConsumerKind::WriteLaw,
                reads: vec![LcwaRead {
                    op: LcwaQueryOp::ForAll,
                    object_type: "commerce.Order".to_owned(),
                    property: None,
                }],
            }],
        };

        assert_eq!(check_lcwa(&input), Vec::new());

        let findings = check_lcwa_with_owa(&input, &graph);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].code, UNHANDLED_UNKNOWN);
        assert_eq!(findings[0].reason, Some(UnknownReason::IncompleteScope));

        input.policy.law_policies.insert(
            "law.no_duplicate_settlement".to_owned(),
            UnknownPolicy::RequireApproval,
        );
        assert_eq!(check_lcwa_with_owa(&input, &graph), Vec::new());
    }

    #[test]
    fn dangling_contradiction_downgrades_closed_lcwa_slices_fail_closed() {
        let dangling_graph = OwaClaimGraph {
            claims: Vec::new(),
            edges: vec![edge("ghost_a", "ghost_b", OwaEdgeKind::Contradicts)],
        };
        assert_eq!(
            effective_closure_with_owa(ClosureMode::Closed, &dangling_graph, "commerce.Order"),
            ClosureMode::Partial
        );

        let input = LcwaCheckInput {
            policy: LcwaPolicySpec {
                connectors: vec![ConnectorCoverage {
                    connector_id: "erp".to_owned(),
                    object_type: "commerce.Order".to_owned(),
                    mode: ClosureMode::Closed,
                    envelope: Some(CompletenessEnvelope {
                        filter_expr: None,
                        max_lag_ms: 5_000,
                    }),
                }],
                ..LcwaPolicySpec::default()
            },
            consumers: vec![LcwaConsumer {
                id: "law.require_closed".to_owned(),
                kind: LcwaConsumerKind::WriteLaw,
                reads: vec![LcwaRead {
                    op: LcwaQueryOp::Count,
                    object_type: "commerce.Order".to_owned(),
                    property: None,
                }],
            }],
        };

        let (mode, reason) =
            slice_closure_status(&input.policy, Some(&dangling_graph), "commerce.Order");
        assert_eq!(mode, ClosureMode::Partial);
        assert_eq!(reason, Some(UnknownReason::IncompleteScope));

        let findings = check_lcwa_with_owa(&input, &dangling_graph);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].code, UNHANDLED_UNKNOWN);
        assert_eq!(findings[0].reason, Some(UnknownReason::IncompleteScope));
    }

    #[test]
    fn slice_closure_status_at_enforces_watermark_freshness_and_presence() {
        let policy = LcwaPolicySpec {
            connectors: vec![ConnectorCoverage {
                connector_id: "erp".to_owned(),
                object_type: "commerce.Order".to_owned(),
                mode: ClosureMode::Closed,
                envelope: Some(CompletenessEnvelope {
                    filter_expr: None,
                    max_lag_ms: 5_000,
                }),
            }],
            ..LcwaPolicySpec::default()
        };
        let by_connector = BTreeMap::from([("erp".to_owned(), 1_000_u64)]);
        let by_type = BTreeMap::from([("commerce.Order".to_owned(), 1_000_u64)]);
        let empty: BTreeMap<String, u64> = BTreeMap::new();

        assert_eq!(
            slice_closure_status_at(
                &policy,
                None,
                "commerce.Order",
                Some(6_000),
                Some(&by_connector)
            ),
            (ClosureMode::Closed, None)
        );
        assert_eq!(
            slice_closure_status_at(&policy, None, "commerce.Order", Some(6_000), Some(&by_type)),
            (ClosureMode::Closed, None)
        );
        assert_eq!(
            slice_closure_status_at(
                &policy,
                None,
                "commerce.Order",
                Some(6_001),
                Some(&by_connector)
            ),
            (ClosureMode::Partial, Some(UnknownReason::StaleWatermark))
        );
        assert_eq!(
            slice_closure_status_at(&policy, None, "commerce.Order", Some(6_000), Some(&empty)),
            (ClosureMode::Partial, Some(UnknownReason::StaleWatermark))
        );
    }
}
