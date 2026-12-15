//! Static local closed-world assumption (LCWA) checks over a [`LcwaPolicySpec`].

use std::collections::{BTreeMap, BTreeSet};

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
        matches!(
            self,
            Self::ForAll | Self::NotExists | Self::Count | Self::Sum
        )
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

/// One LCWA finding.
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

/// Check every connector, property closure and consumer read; findings are sorted and deduplicated.
#[must_use]
pub fn check_lcwa(input: &LcwaCheckInput) -> Vec<LcwaFinding> {
    let policy = &input.policy;
    let mut findings = BTreeSet::new();
    let mut seen_conn = BTreeSet::new();
    let mut type_reason: BTreeMap<&str, UnknownReason> = BTreeMap::new();
    for c in &policy.connectors {
        let at = |code| LcwaFinding::new(code, &c.connector_id, &c.object_type, None);
        if !seen_conn.insert((c.connector_id.as_str(), c.object_type.as_str())) {
            findings.insert(at(DUPLICATE_CLOSURE));
        }
        let env = c.envelope.as_ref();
        let has_filter = env.is_some_and(|e| {
            e.filter_expr
                .as_deref()
                .is_some_and(|f| !f.trim().is_empty())
        });
        let missing = match c.mode {
            ClosureMode::Closed => env.is_none(),
            ClosureMode::Partial => env.is_some() && !has_filter,
            ClosureMode::Open => false,
        };
        if missing {
            findings.insert(at(MISSING_ENVELOPE));
        }
        if env.is_some_and(|e| e.max_lag_ms == 0) {
            findings.insert(at(ZERO_MAX_LAG));
        }
        let reason = match c.mode {
            ClosureMode::Open | ClosureMode::Partial => Some(UnknownReason::IncompleteScope),
            ClosureMode::Closed if env.is_none() || has_filter => {
                Some(UnknownReason::IncompleteScope)
            }
            ClosureMode::Closed if env.is_some_and(|e| e.max_lag_ms == 0) => {
                Some(UnknownReason::StaleWatermark)
            }
            ClosureMode::Closed => None,
        };
        if let Some(reason) = reason {
            type_reason
                .entry(c.object_type.as_str())
                .and_modify(|prev| {
                    if reason == UnknownReason::IncompleteScope {
                        *prev = UnknownReason::IncompleteScope;
                    }
                })
                .or_insert(reason);
        }
    }
    let mut seen_prop = BTreeSet::new();
    let mut open_props = BTreeSet::new();
    for closure in &policy.properties {
        let key = (closure.object_type.as_str(), closure.property.as_str());
        if !seen_prop.insert(key) {
            findings.insert(LcwaFinding::new(
                DUPLICATE_CLOSURE,
                &closure.object_type,
                &closure.object_type,
                Some(&closure.property),
            ));
        }
        if matches!(closure.mode, ClosureMode::Open | ClosureMode::Partial) {
            open_props.insert(key);
        }
    }
    for consumer in &input.consumers {
        let Some(code) = consumer_code(policy, consumer) else {
            continue;
        };
        for read in &consumer.reads {
            if !read.op.needs_closure() {
                continue;
            }
            let reason =
                if read.property.as_deref().is_some_and(|p| {
                    BTreeSet::contains(&open_props, &(read.object_type.as_str(), p))
                }) {
                    Some(UnknownReason::OpenProperty)
                } else {
                    type_reason.get(read.object_type.as_str()).copied()
                };
            if let Some(reason) = reason {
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
