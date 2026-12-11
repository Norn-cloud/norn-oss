//! Metric derivation, admission and source frontiers for an installed revision.
use super::{AdHocQuestions, QuestionSnapshot};
use crate::{authz::ReadCapability, host::DevHost, refusal::Refusal, scope::CellScope};
use norn_cell::{HostStore, InstalledDefinitionSet, compute::QueryContext, engine::SqlEngine};
use norn_checker::{
    EffectiveCatalog,
    entity_scopes::ScopedView,
    metric::{
        compute::QuestionPlan,
        derive::{MetricSpace, derive_metric_space},
    },
};
use norn_ir::{ArtifactEnvelope, LawRoot, MetricDefinition, RuntimeObject};
use norn_kernel::authz::AccessRequest;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

/// Resource identity and policy inputs for one question read.
pub struct ReadResource<'a> {
    pub object_type: &'a str,
    pub id: &'a str,
    pub values: Option<&'a RuntimeObject>,
}

/// Map a revision's governed resource through its host's policy.
pub trait RevisionAccess: Send + Sync {
    fn request(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        resource: ReadResource<'_>,
    ) -> Result<AccessRequest, Refusal>;
    fn collection(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
    ) -> Result<AccessRequest, Refusal>;
}
/// Metric definitions derived from one installed definitions revision.
pub(super) struct Derived {
    /// The receipt of the revision they were derived from.
    receipt: String,
    pub(super) definitions: Vec<MetricDefinition>,
    catalog: EffectiveCatalog,
    /// The space itself, which admits every question (none when nothing is
    /// installed, so nothing is admitted).
    space: Option<MetricSpace>,
}

#[derive(Clone, Default)]
pub(crate) struct QuestionCache(Arc<Mutex<Option<Arc<Derived>>>>);

/// The dev host's question authority across revisions: the per-session
/// lineage handle key, and the metric space of the last revision asked about.
///
/// METRIC-DERIVE-1: the metrics are derived from the active revision's
/// admitted artifacts (sums of properties declared additive, declared ratios
/// and conserved ratios, each at a time grain), never declared by a request.
/// A new revision is derived again on its first question; nothing is cached
/// across revisions.
pub struct DerivedQuestions<A> {
    pub(super) access: A,
    pub(super) handle_key: Vec<u8>,
    scope: CellScope,
    label: String,
    configured_connections: BTreeMap<String, norn_cell::flow_run::ConnectionBindingPin>,
    cache: QuestionCache,
}

impl<A: RevisionAccess> DerivedQuestions<A> {
    /// A runtime for the cell at `scope`, keyed by the host's lineage secret
    /// (at least 32 bytes, held by the host, never derived from cell data).
    #[must_use]
    pub fn new(handle_key: [u8; 32], scope: CellScope) -> Self
    where
        A: Default,
    {
        Self::with_access(handle_key, scope, A::default())
    }

    /// A keyed runtime for this cell and its read policy.
    pub fn with_access(handle_key: [u8; 32], scope: CellScope, access: A) -> Self {
        Self {
            access,
            handle_key: handle_key.to_vec(),
            scope,
            label: "dev".into(),
            configured_connections: BTreeMap::new(),
            cache: QuestionCache::default(),
        }
    }

    #[cfg(feature = "scenario-harness")]
    pub(crate) fn with_cache(mut self, cache: QuestionCache) -> Self {
        self.cache = cache;
        self
    }

    /// [`Self::new`] keyed by a host secret of any length of at least 32
    /// bytes (a stage's `NORN_LINEAGE_KEY`); none for a shorter one.
    #[must_use]
    pub fn keyed(handle_key: &[u8], scope: CellScope) -> Option<Self>
    where
        A: Default,
    {
        (handle_key.len() >= 32).then(|| Self {
            access: A::default(),
            handle_key: handle_key.to_vec(),
            scope,
            label: "dev".into(),
            configured_connections: BTreeMap::new(),
            cache: QuestionCache::default(),
        })
    }

    /// Label the answer frontier's population and mapping pins with `label`
    /// (`dev` by default; a hosted cell says `tenant`). A label only.
    #[must_use]
    pub fn with_label(mut self, label: &str) -> Self {
        label.clone_into(&mut self.label);
        self
    }

    /// Register host-configured `(connection_id -> mapping_id)` bindings so
    /// every configured connector sharing a mapping is required even before
    /// its first sync writes a `source.Connection` record.
    #[must_use]
    pub fn with_configured_connections(mut self, connections: BTreeMap<String, String>) -> Self {
        self.configured_connections = connections
            .into_iter()
            .map(|(connection_id, mapping_id)| {
                (
                    connection_id.clone(),
                    norn_cell::flow_run::ConnectionBindingPin {
                        connection_id,
                        mapping_id,
                        connector_id: None,
                    },
                )
            })
            .collect();
        self
    }

    /// Register host-configured `(connection_id, mapping_id, connector_id)` bindings (`STEP-PIN-1`).
    #[must_use]
    pub fn with_configured_bindings(
        mut self,
        bindings: BTreeSet<norn_cell::flow_run::ConnectionBindingPin>,
    ) -> Self {
        self.configured_connections = bindings
            .into_iter()
            .map(|pin| (pin.connection_id.clone(), pin))
            .collect();
        self
    }

    /// The question runtime for `host`'s active revision, using only the cell's
    /// durable clock and connector heartbeats (`now_ms == 0`).
    ///
    /// # Errors
    /// The active revision cannot be read, or its metric space does not derive.
    pub fn questions<E: SqlEngine>(
        &self,
        host: &DevHost<E>,
    ) -> Result<DerivedRuntime<'_, A>, Refusal> {
        self.questions_at(host, 0)
    }

    /// The question runtime for `host`'s active revision observed at wall-clock
    /// `now_ms` (Unix milliseconds; `0` falls back to durable store clocks),
    /// ensuring an idle cell with a paused connector ages from `Exact` to
    /// `Fresh` and `Stale` without requiring new commits.
    ///
    /// # Errors
    /// The active revision cannot be read, or its metric space does not derive.
    pub fn questions_at<E: SqlEngine>(
        &self,
        host: &DevHost<E>,
        now_ms: u64,
    ) -> Result<DerivedRuntime<'_, A>, Refusal> {
        let mut cache = self.cache.0.lock().map_err(Refusal::host)?;
        let epoch = host.definition_read()?;
        let cell = host.cell()?;
        let reader = cell.owner().read();
        let identity = reader
            .active_definitions_identity()
            .map_err(Refusal::host)?;
        let receipt = identity.as_ref().map_or("", |(_, digest)| digest);
        let derived = match cache.as_ref() {
            Some(derived) if derived.receipt == receipt => Arc::clone(derived),
            Some(_) | None => {
                let active = if let Some((version, digest)) = identity.as_ref() {
                    let installed = reader
                        .installed_definitions(Some(*version))
                        .map_err(Refusal::host)?
                        .filter(|set| set.receipt_sha256 == *digest)
                        .ok_or_else(|| {
                            Refusal::host("the active definitions changed while read")
                        })?;
                    Some(installed)
                } else {
                    None
                };
                drop(cell);
                drop(epoch);
                let derived = Arc::new(derive(&self.scope, receipt.to_owned(), active.as_ref())?);
                *cache = Some(Arc::clone(&derived));
                derived
            }
        };
        Ok(DerivedRuntime {
            metrics: self,
            derived,
            request_now_ms: (now_ms > 0).then_some(now_ms),
            configured_override: BTreeMap::new(),
        })
    }
}

/// Derive the metric space of an installed revision. A cell with nothing
/// installed has no metrics.
fn derive(
    scope: &CellScope,
    receipt: String,
    active: Option<&InstalledDefinitionSet>,
) -> Result<Derived, Refusal> {
    let Some(active) = active else {
        return Ok(Derived {
            receipt,
            definitions: Vec::new(),
            catalog: EffectiveCatalog::default(),
            space: None,
        });
    };
    let artifacts: Vec<ArtifactEnvelope> =
        serde_json::from_str(&active.canonical_set).map_err(Refusal::host)?;
    let view = ScopedView::bound(&scope.as_scope_ref(), &artifacts, &[], &BTreeSet::new());
    let space = derive_metric_space(&view, &LawRoot::Cell(scope.key())).map_err(|findings| {
        Refusal::host(format!(
            "the active revision's metric space does not derive: {} finding(s)",
            findings.len()
        ))
    })?;
    Ok(Derived {
        receipt,
        definitions: space
            .candidates()
            .iter()
            .map(|candidate| candidate.definition.clone())
            .collect(),
        catalog: space.catalog().clone(),
        space: Some(space),
    })
}

/// Rows an ad-hoc question may scan per evaluation: the limit profile's
/// question bound, the most admission accepts.
pub const MAX_ROWS: u32 = norn_ir::QuestionLimits::DEFAULT.max_scanned_records;
/// Buckets an ad-hoc answer may hold.
pub const MAX_BUCKETS: usize = 5_000;

/// One request's view of [`DerivedQuestions`]: the active revision's metrics.
/// Questions are ad hoc (`:evaluate`, `:trace`); the cell declares no named
/// questions.
pub struct DerivedRuntime<'m, A> {
    pub(super) metrics: &'m DerivedQuestions<A>,
    pub(super) derived: Arc<Derived>,
    request_now_ms: Option<u64>,
    configured_override: BTreeMap<String, norn_cell::flow_run::ConnectionBindingPin>,
}

impl<A> DerivedRuntime<'_, A> {
    /// Merge per-request scoped `(connection_id -> mapping_id)` bindings into
    /// this request's required-source check.
    #[must_use]
    pub fn with_configured_connections(mut self, connections: BTreeMap<String, String>) -> Self {
        for (connection_id, mapping_id) in connections {
            self.configured_override.insert(
                connection_id.clone(),
                norn_cell::flow_run::ConnectionBindingPin {
                    connection_id,
                    mapping_id,
                    connector_id: None,
                },
            );
        }
        self
    }

    /// Merge optional per-request scoped `(connection_id, mapping_id, connector_id)` bindings.
    #[must_use]
    pub fn with_configured(
        mut self,
        connections: Option<BTreeSet<norn_cell::flow_run::ConnectionBindingPin>>,
    ) -> Self {
        if let Some(connections) = connections {
            for pin in connections {
                self.configured_override
                    .insert(pin.connection_id.clone(), pin);
            }
        }
        self
    }

    pub(super) fn effective_configured_bindings(
        &self,
    ) -> BTreeSet<norn_cell::flow_run::ConnectionBindingPin> {
        let mut combined = self.metrics.configured_connections.clone();
        combined.extend(
            self.configured_override
                .iter()
                .map(|(k, v)| (k.clone(), v.clone())),
        );
        combined.into_values().collect()
    }

    pub(super) fn effective_configured(&self) -> BTreeMap<String, String> {
        self.effective_configured_bindings()
            .into_iter()
            .map(|pin| (pin.connection_id, pin.mapping_id))
            .collect()
    }
}

/// The object type a read of `resource` is governed by: a derived sum's
/// semantic model, and a type name itself. A ratio is governed by its
/// operands' type only when the numerator and the denominator are sums over
/// the same type; otherwise it names no type and every read of it is refused.
/// Admission authorizes each operand against its own type as well, so a
/// caller who cannot read the denominator's type never gets the ratio.
#[must_use]
pub fn governed<'a>(definitions: &'a [MetricDefinition], resource: &'a str) -> &'a str {
    let find = |name: &str| {
        definitions
            .iter()
            .find(|definition| definition.name == name)
    };
    let model = |name: &str| {
        find(name)?
            .type_params
            .metric_aggregation_params
            .as_ref()
            .map(|params| params.semantic_model.0.as_str())
    };
    let Some(metric) = find(resource) else {
        return resource;
    };
    if let Some(model) = model(resource) {
        return model;
    }
    let operand = |name: Option<&'a String>| name.and_then(|name| model(name));
    match (
        operand(metric.type_params.numerator.as_ref()),
        operand(metric.type_params.denominator.as_ref()),
    ) {
        (Some(numerator), Some(denominator)) if numerator == denominator => numerator,
        _ => resource,
    }
}

impl<A> DerivedRuntime<'_, A> {
    /// The cell's own frontier: its main world, the caller as the population,
    /// the active revision as the mapping pin, the cell's persisted clock
    /// advanced by the trusted request clock (`request_now_ms`), and real
    /// connector cursors/watermarks/heartbeats for every external source
    /// feeding the question's types (QUERY-FRESH-1).
    pub(super) fn live_frontier<E: SqlEngine>(
        &self,
        store: &HostStore<E>,
        plan: &QuestionPlan,
        actor: &str,
    ) -> Result<QuestionSnapshot, Refusal> {
        let clock_floor = store.read().clock_floor().map_err(Refusal::from_compute)?;
        let configured = self.effective_configured();
        let freshness = store
            .source_freshness_snapshot_with_configured(norn_cell::MAIN_WORLD, plan, &configured)
            .map_err(Refusal::from_compute)?;
        let now_ms = if freshness.source_cursors.is_empty() && freshness.watermarks.is_empty() {
            clock_floor
        } else {
            clock_floor
                .max(freshness.max_heartbeat_ms)
                .max(self.request_now_ms.unwrap_or(0))
        };
        Ok(QuestionSnapshot {
            context: QueryContext {
                world: norn_cell::MAIN_WORLD.to_owned(),
                scope: self.metrics.scope.key(),
                population_pin: format!("{}:{actor}", self.metrics.label),
                authorization_epoch: 1,
                mapping_pin: format!("{}:{}", self.metrics.label, self.derived.receipt),
                now_ms,
                source_cursors: freshness.source_cursors,
                watermarks: freshness.watermarks,
            },
            cutoff: None,
        })
    }
    pub(super) fn pinned_frontier<E: SqlEngine>(
        &self,
        store: &HostStore<E>,
        plan: &QuestionPlan,
        actor: &str,
        answered: Option<(u64, u64)>,
    ) -> Result<QuestionSnapshot, Refusal> {
        let Some((frontier, now)) = answered else {
            return self.live_frontier(store, plan, actor);
        };
        let freshness = store
            .source_freshness_snapshot_at(
                norn_cell::MAIN_WORLD,
                plan,
                frontier,
                now,
                &BTreeMap::new(),
            )
            .map_err(Refusal::from_compute)?;
        Ok(QuestionSnapshot {
            context: QueryContext {
                world: norn_cell::MAIN_WORLD.to_owned(),
                scope: self.metrics.scope.key(),
                population_pin: format!("{}:{actor}", self.metrics.label),
                authorization_epoch: 1,
                mapping_pin: format!("{}:{}", self.metrics.label, self.derived.receipt),
                now_ms: now,
                source_cursors: freshness.source_cursors,
                watermarks: freshness.watermarks,
            },
            cutoff: None,
        })
    }
}
impl<E: SqlEngine, A: RevisionAccess> AdHocQuestions<E> for DerivedRuntime<'_, A> {
    fn in_world(
        &self,
        host: &DevHost<E>,
    ) -> Result<Option<crate::question_routes::WorldQuestions<'_, E>>, Refusal> {
        let world = self
            .metrics
            .questions_at(host, self.request_now_ms.unwrap_or(0))?
            .with_configured(Some(self.effective_configured_bindings()));
        Ok(Some(Box::new(world)))
    }
    fn definitions(&self) -> &[MetricDefinition] {
        &self.derived.definitions
    }
    fn unit_partition(&self, metric: &str) -> Vec<String> {
        let Some(space) = &self.derived.space else {
            return Vec::new();
        };
        space
            .candidates()
            .iter()
            .find(|candidate| candidate.definition.name == metric)
            .map_or_default(|candidate| {
                candidate
                    .unit_partition
                    .iter()
                    .map(|path| {
                        path.links
                            .iter()
                            .map(|link| link.0.as_str())
                            .chain(std::iter::once(path.property.0.as_str()))
                            .collect::<Vec<_>>()
                            .join(".")
                    })
                    .collect()
            })
    }
    fn catalog(&self) -> &EffectiveCatalog {
        &self.derived.catalog
    }
    fn metric_space(&self) -> Option<&MetricSpace> {
        self.derived.space.as_ref()
    }
    fn max_rows(&self) -> u32 {
        MAX_ROWS
    }
    fn max_buckets(&self) -> usize {
        MAX_BUCKETS
    }
}
