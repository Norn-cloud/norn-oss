//! Dependency change tracking for live subscriptions (`UI-LIVE-1`).

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use norn_api::live::Dependency;
use norn_cell::engine::SqlValue;

const MAX_OBJECT_CHANGES: usize = 4096;

/// Coarse invalidation domains tracked alongside per-object changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Domain {
    /// Any object type or key may have changed.
    AllObjects,
    /// Definitions, policy, or open-checkpoint fence changed.
    Policy,
    /// A read view or ledger/receipt cursor changed.
    View,
    /// The inbox changed.
    Inbox,
    /// Decisions changed.
    Decisions,
    /// Automation runs changed.
    Runs,
    /// Scenarios changed.
    Scenarios,
}

/// Set of object mutations and coarse domains accumulated since the last publish.
#[derive(Debug, Default, Clone)]
pub struct Changes {
    /// Mutated `(object_type, object_key)` pairs.
    pub objects: BTreeSet<(String, String)>,
    domains: BTreeSet<Domain>,
}

impl Changes {
    /// Whether no object or domain change has been recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.objects.is_empty() && self.domains.is_empty()
    }

    /// Mark a coarse domain dirty.
    pub fn mark(&mut self, domain: Domain) {
        self.domains.insert(domain);
    }

    /// Whether `domain` is marked dirty.
    #[must_use]
    pub fn touches(&self, domain: Domain) -> bool {
        self.domains.contains(&domain)
    }

    /// Whether these changes may affect a live subscription's `dependency`.
    #[must_use]
    pub fn intersects(&self, dependency: &Dependency) -> bool {
        self.touches(Domain::Policy)
            || match dependency {
                Dependency::Object { object_type, key } => {
                    self.touches(Domain::AllObjects)
                        || match key {
                            Some(specific) => self
                                .objects
                                .contains(&(object_type.clone(), specific.clone())),
                            None => self
                                .objects
                                .range((object_type.clone(), String::new())..)
                                .next()
                                .is_some_and(|(changed_type, _)| changed_type == object_type),
                        }
                }
                Dependency::View => self.touches(Domain::View),
                Dependency::Inbox => self.touches(Domain::Inbox),
                Dependency::Decisions => self.touches(Domain::Decisions),
                Dependency::Runs => self.touches(Domain::Runs),
                Dependency::Scenarios => self.touches(Domain::Scenarios),
                Dependency::Policy => false,
            }
    }

    /// Merge `incoming` into this change set, enforcing the object-set bound.
    pub fn merge(&mut self, incoming: Self) {
        self.objects.extend(incoming.objects);
        self.domains.extend(incoming.domains);
        self.bound();
    }

    fn bound(&mut self) {
        if self.touches(Domain::AllObjects) || self.objects.len() > MAX_OBJECT_CHANGES {
            self.mark(Domain::AllObjects);
            self.objects.clear();
        }
    }

    fn object(&mut self, params: &[SqlValue], (kind, key): (usize, usize)) {
        if let (Some(SqlValue::Text(kind)), Some(SqlValue::Text(key))) =
            (params.get(kind), params.get(key))
        {
            self.objects.insert((kind.clone(), key.clone()));
        } else {
            self.mark(Domain::AllObjects);
        }
    }

    fn ledger(&mut self, event: &str) {
        if !event.contains("data_quality_finding") && !event.contains("marking.declassified") {
            return;
        }
        let Ok(event) = serde_json::from_str::<serde_json::Value>(event) else {
            self.mark(Domain::AllObjects);
            return;
        };
        let subject = if event.get("op").and_then(serde_json::Value::as_str)
            == Some("data_quality_finding")
        {
            event.pointer("/fact/subjects/0")
        } else if event.get("type").and_then(serde_json::Value::as_str)
            == Some("marking.declassified")
        {
            Some(&event)
        } else {
            return;
        };
        let text = |field| {
            subject
                .and_then(|subject| subject.get(field))
                .and_then(serde_json::Value::as_str)
        };
        if let (Some(kind), Some(key)) = (text("objectType"), text("key")) {
            self.objects.insert((kind.to_owned(), key.to_owned()));
        } else {
            self.mark(Domain::AllObjects);
        }
        self.mark(Domain::Inbox);
    }

    /// Record a SQL mutation (`verb`, `table`, `params`) emitted by a `SqlEngine`.
    pub fn note(&mut self, verb: &str, table: &str, params: &[SqlValue]) {
        match (verb, table) {
            ("INSERT", "_norn_fact_values") => {
                self.object(params, (2, 3));
                self.mark(Domain::View);
                self.mark(Domain::Inbox);
            }
            ("INSERT", "_norn_marking_snapshot") => self.object(params, (1, 2)),
            ("UPDATE", "_norn_marking_snapshot") => self.object(params, (2, 3)),
            (_, "_norn_fact_values" | "_norn_dispute_resolution") => {
                self.mark(Domain::AllObjects);
                self.mark(Domain::View);
                self.mark(Domain::Inbox);
            }
            (_, "_norn_definition_active") => self.mark(Domain::Policy),
            (_, "_norn_meta") if matches!(params.first(), Some(SqlValue::Text(key)) if key == "open_checkpoint:fenced") =>
            {
                self.mark(Domain::Policy);
            }
            (_, "_norn_inbox") => {
                if matches!(params.get(1), Some(SqlValue::Text(id)) if id.starts_with("mapping-conflict:"))
                {
                    self.mark(Domain::AllObjects);
                }
                self.mark(Domain::View);
                self.mark(Domain::Inbox);
            }
            (_, "_norn_decision") => {
                self.mark(Domain::Decisions);
                self.mark(Domain::Inbox);
                self.mark(Domain::View);
            }
            (_, "_norn_run") => {
                self.mark(Domain::Runs);
                self.mark(Domain::View);
            }
            (_, "_norn_ledger") => {
                self.mark(Domain::View);
                if let Some(SqlValue::Text(event)) = params.get(3) {
                    self.ledger(event);
                }
            }
            (_, "_norn_receipt") => self.mark(Domain::View),
            _ => {}
        }
        self.bound();
    }
}

/// Per-cell change accumulator synchronized with the active live-watcher generation.
#[derive(Debug)]
pub struct Committed {
    /// Monotonic commit epoch (incremented on any non-empty change).
    pub epoch: u64,
    /// Monotonic policy epoch (incremented on any `Domain::Policy` change).
    pub policy_epoch: u64,
    pending: Changes,
    watchers: Arc<AtomicU64>,
    generation: u64,
}

impl Committed {
    /// Create a fresh tracker linked to `watchers` (odd = active live readers).
    #[must_use]
    pub fn new(watchers: Arc<AtomicU64>) -> Self {
        Self {
            epoch: 0,
            policy_epoch: 0,
            pending: Changes::default(),
            watchers,
            generation: 0,
        }
    }

    fn generation(&mut self) -> u64 {
        let generation = self.watchers.load(Ordering::Acquire);
        if self.generation != generation {
            self.pending = Changes::default();
            self.generation = generation;
        }
        generation
    }

    /// Drain all pending changes accumulated while watchers were active.
    pub fn take(&mut self) -> Changes {
        self.generation();
        std::mem::take(&mut self.pending)
    }

    /// Push a committed [`Changes`] set; ignored when empty, retained only while watched.
    pub fn push(&mut self, changes: Changes) {
        if changes.is_empty() {
            return;
        }
        self.epoch = self.epoch.wrapping_add(1);
        if changes.touches(Domain::Policy) {
            self.policy_epoch = self.policy_epoch.wrapping_add(1);
        }
        if self.generation() % 2 == 1 {
            self.pending.merge(changes);
        }
    }
}
