//! Static local closed-world assumption (LCWA) checks over a
//! [`LcwaPolicySpec`].
//!
//! An object type no connector covers is native and closed by construction.
//! A federated type is open when any connector covers it as `open` or
//! `partial`; a property is open when its [`PropertyClosure`] says so. Over an
//! open slice one witness still proves `exists`, but `not exists`, `forall`,
//! `count` and `sum` can only answer `Unknown`. A question must either handle
//! that `Unknown` or answer `known_only`, and a write law must declare its
//! [`UnknownPolicy`]; otherwise the read silently assumes a closed world.

use std::collections::BTreeSet;

pub use norn_ir::v2::closure::{
    ClosureMode, CompletenessEnvelope, ConnectorCoverage, KleeneVal, LcwaPolicySpec,
    PropertyClosure, QueryClosurePolicy, UnknownPolicy, UnknownReason,
};

/// A federated connector without the envelope its mode needs.
pub const MISSING_ENVELOPE: &str = "lcwa.connector.missing_envelope";
/// A completeness envelope that is stale the moment it is read.
pub const ZERO_MAX_LAG: &str = "lcwa.connector.zero_max_lag";
/// The same connector coverage or property closure declared twice.
pub const DUPLICATE_CLOSURE: &str = "lcwa.declaration.duplicate_closure";
/// A strict question folds an open slice without handling `Unknown`.
pub const SILENT_CWA_OVER_OPEN: &str = "lcwa.query.silent_cwa_over_open";
/// A `known_only` question over an open slice; its answers carry their scope.
pub const KNOWN_ONLY_SCOPE: &str = "lcwa.query.known_only_scope";
/// A write law folds an open slice without an [`UnknownPolicy`].
pub const UNHANDLED_UNKNOWN: &str = "lcwa.law.unhandled_unknown";

/// How a consumer reads a slice.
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
    /// Whether the answer depends on every row being observed.
    #[must_use]
    pub fn needs_closure(self) -> bool {
        match self {
            Self::ForAll | Self::NotExists | Self::Count | Self::Sum => true,
            Self::Exists | Self::FieldRead => false,
        }
    }
}

/// One read of an object type, or of one of its properties.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LcwaRead {
    pub op: LcwaQueryOp,
    pub object_type: String,
    pub property: Option<String>,
}

/// What reads a slice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LcwaConsumerKind {
    /// A question; `handles_unknown` when its answer type admits `Unknown`.
    Question { handles_unknown: bool },
    /// A write law guarding commits.
    WriteLaw,
}

/// One question or write law and the reads it makes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LcwaConsumer {
    pub id: String,
    pub kind: LcwaConsumerKind,
    pub reads: Vec<LcwaRead>,
}

/// A closure policy and the consumers checked against it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LcwaCheckInput {
    pub policy: LcwaPolicySpec,
    pub consumers: Vec<LcwaConsumer>,
}

/// One LCWA finding: a registered code, the connector, question or law it
/// concerns, the slice, and why that slice can be `Unknown`.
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

/// Check every connector, property closure and consumer read; findings are
/// sorted and deduplicated.
#[must_use]
pub fn check_lcwa(input: &LcwaCheckInput) -> Vec<LcwaFinding> {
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
                && let Some(reason) = open_reason(policy, read)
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

fn open_reason(policy: &LcwaPolicySpec, read: &LcwaRead) -> Option<UnknownReason> {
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
    let mut stale = false;
    for c in policy
        .connectors
        .iter()
        .filter(|c| c.object_type == read.object_type)
    {
        match c.mode {
            ClosureMode::Open | ClosureMode::Partial => {
                return Some(UnknownReason::IncompleteScope);
            }
            ClosureMode::Closed => match c.envelope.as_ref() {
                None => return Some(UnknownReason::IncompleteScope),
                Some(env)
                    if env
                        .filter_expr
                        .as_deref()
                        .is_some_and(|f| !f.trim().is_empty()) =>
                {
                    return Some(UnknownReason::IncompleteScope);
                }
                Some(env) if env.max_lag_ms == 0 => stale = true,
                Some(_) => {}
            },
        }
    }
    stale.then_some(UnknownReason::StaleWatermark)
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
#[rustfmt::skip]
mod tests {
    use super::*;
    use ClosureMode::{Closed, Open, Partial};
    use LcwaConsumerKind::{Question, WriteLaw};
    use LcwaQueryOp::{Count, Exists, FieldRead, ForAll, NotExists, Sum};
    use UnknownReason::{IncompleteScope as Scope, OpenProperty as Prop};

    fn cov(id: &str, ty: &str, mode: ClosureMode, env: Option<(Option<&str>, u64)>) -> ConnectorCoverage { ConnectorCoverage { connector_id: id.into(), object_type: ty.into(), mode, envelope: env.map(|(f, max_lag_ms)| CompletenessEnvelope { filter_expr: f.map(Into::into), max_lag_ms }) } }
    fn prop(ty: &str, property: &str, mode: ClosureMode) -> PropertyClosure { PropertyClosure { object_type: ty.into(), property: property.into(), mode } }
    fn codes(policy: LcwaPolicySpec) -> Vec<&'static str> { check_lcwa(&LcwaCheckInput { policy, consumers: vec![] }).into_iter().map(|f| f.code).collect() }

    #[test]
    fn reads_over_open_slices_need_unknown_handling() {
        let base = LcwaPolicySpec {
            connectors: vec![cov("erp", "Invoice", Partial, Some((Some("branch in ['a','b']"), 60_000))), cov("crm", "Lead", Closed, Some((None, 1_000))), cov("erp2", "Mix", Closed, Some((None, 1_000))), cov("erp3", "Mix", Partial, None), cov("f", "Scoped", Closed, Some((Some("r == 1"), 1_000))), cov("z", "ZeroLag", Closed, Some((None, 0)))],
            properties: vec![prop("Vendor", "sanctions_hits", Open), prop("Vendor", "status", Closed)],
            ..LcwaPolicySpec::default()
        };
        let (folds, strict, handled) = (vec![NotExists, ForAll, Count, Sum], Question { handles_unknown: false }, Question { handles_unknown: true });
        let none: Option<(&str, UnknownReason)> = None;
        let rows = [
            (folds.clone(), "Order", None, strict, None, None, none),
            (folds.clone(), "Lead", None, strict, None, None, none),
            (folds.clone(), "Vendor", Some("status"), WriteLaw, None, None, none),
            (vec![Exists, FieldRead], "Invoice", None, strict, None, None, none),
            (vec![Exists, FieldRead], "Vendor", Some("sanctions_hits"), WriteLaw, None, None, none),
            (folds.clone(), "Invoice", None, strict, None, None, Some((SILENT_CWA_OVER_OPEN, Scope))),
            (folds.clone(), "Invoice", None, strict, Some(QueryClosurePolicy::Strict), None, Some((SILENT_CWA_OVER_OPEN, Scope))),
            (folds.clone(), "Vendor", Some("sanctions_hits"), strict, None, None, Some((SILENT_CWA_OVER_OPEN, Prop))),
            (folds.clone(), "Invoice", None, handled, None, None, none),
            (folds.clone(), "Invoice", None, strict, Some(QueryClosurePolicy::KnownOnly), None, Some((KNOWN_ONLY_SCOPE, Scope))),
            (folds.clone(), "Vendor", Some("sanctions_hits"), WriteLaw, None, None, Some((UNHANDLED_UNKNOWN, Prop))),
            (folds.clone(), "Invoice", None, WriteLaw, None, Some(UnknownPolicy::Refuse), none),
            (folds.clone(), "Vendor", Some("sanctions_hits"), WriteLaw, None, Some(UnknownPolicy::RequireApproval), none),
            (folds.clone(), "Mix", None, strict, None, None, Some((SILENT_CWA_OVER_OPEN, Scope))),
            (folds.clone(), "Scoped", None, strict, None, None, Some((SILENT_CWA_OVER_OPEN, Scope))),
            (folds, "ZeroLag", None, strict, None, None, Some((SILENT_CWA_OVER_OPEN, UnknownReason::StaleWatermark))),
        ];
        for (ops, ty, property, kind, query, law, expected) in rows {
            for op in ops {
                let mut policy = base.clone();
                policy.query_policies.extend(query.map(|q| ("c".to_owned(), q)));
                policy.law_policies.extend(law.map(|l| ("c".to_owned(), l)));
                let read = LcwaRead { op, object_type: ty.into(), property: property.map(Into::into) };
                let found: Vec<_> = check_lcwa(&LcwaCheckInput { policy, consumers: vec![LcwaConsumer { id: "c".into(), kind, reads: vec![read] }] }).into_iter().filter(|f| f.subject == "c").collect();
                let want: Vec<_> = expected.map(|(code, reason)| LcwaFinding { reason: Some(reason), ..LcwaFinding::new(code, "c", ty, property) }).into_iter().collect();
                assert_eq!(found, want, "{op:?} {ty} {property:?}");
            }
        }
    }

    #[test]
    fn connector_envelopes_and_duplicate_declarations() {
        let spec = |connectors, properties| LcwaPolicySpec { connectors, properties, ..LcwaPolicySpec::default() };
        let rows = [
            (spec(vec![cov("c", "T", Closed, None)], vec![]), vec![MISSING_ENVELOPE]),
            (spec(vec![cov("c", "T", Closed, Some((None, 0)))], vec![]), vec![ZERO_MAX_LAG]),
            (spec(vec![cov("c", "T", Closed, Some((None, 5)))], vec![]), vec![]),
            (spec(vec![cov("c", "T", Partial, None), cov("c", "U", Open, None)], vec![]), vec![]),
            (spec(vec![cov("c", "T", Partial, Some((None, 5)))], vec![]), vec![MISSING_ENVELOPE]),
            (spec(vec![cov("c", "T", Partial, Some((Some("   "), 5)))], vec![]), vec![MISSING_ENVELOPE]),
            (spec(vec![cov("c", "T", Partial, Some((Some("x"), 0)))], vec![]), vec![ZERO_MAX_LAG]),
            (spec(vec![cov("c", "T", Open, None), cov("c", "T", Open, None)], vec![]), vec![DUPLICATE_CLOSURE]),
            (spec(vec![], vec![prop("T", "p", Open), prop("T", "p", Closed), prop("T", "q", Open)]), vec![DUPLICATE_CLOSURE]),
        ];
        for (policy, want) in rows {
            assert_eq!(codes(policy.clone()), want, "{policy:?}");
        }
        assert_eq!((ClosureMode::default(), QueryClosurePolicy::default(), UnknownPolicy::default()), (Closed, QueryClosurePolicy::Strict, UnknownPolicy::Refuse));
    }

    fn rt<T: serde::Serialize + serde::de::DeserializeOwned>(wire: &str) -> Result<String, String> { serde_json::from_str::<T>(wire).and_then(|v| serde_json::to_string(&v)).map_err(|e| e.to_string()) }

    #[test]
    fn closure_contracts_roundtrip_and_refuse_unknown_fields() {
        let spec = r#"{"connectors":[{"connectorId":"erp","objectType":"Invoice","mode":"partial","envelope":{"filterExpr":"branch == 'a'","maxLagMs":60000}}],"properties":[{"objectType":"Vendor","property":"sanctions_hits","mode":"open"}],"queryPolicies":{"q":"known_only"},"lawPolicies":{"l":"require_approval"}}"#;
        type Roundtrip = fn(&str) -> Result<String, String>;
        let rows: [(Roundtrip, &str, bool); 8] = [
            (rt::<LcwaPolicySpec>, spec, true),
            (rt::<KleeneVal>, r#"{"kind":"unknown","reason":"stale_watermark"}"#, true),
            (rt::<KleeneVal>, r#"{"kind":"known_false"}"#, true),
            (rt::<KleeneVal>, r#"{"kind":"known_true","extra":1}"#, false),
            (rt::<LcwaPolicySpec>, r#"{"extra":[]}"#, false),
            (rt::<ConnectorCoverage>, r#"{"connectorId":"c","objectType":"T","mode":"open","extra":1}"#, false),
            (rt::<CompletenessEnvelope>, r#"{"maxLagMs":1,"extra":1}"#, false),
            (rt::<PropertyClosure>, r#"{"objectType":"T","property":"p","mode":"closed","extra":1}"#, false),
        ];
        for (roundtrip, wire, ok) in rows {
            assert_eq!(roundtrip(wire).ok(), ok.then(|| wire.to_owned()), "{wire}");
        }
    }
}
