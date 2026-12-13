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
