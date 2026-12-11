//! Hosted policy and historical request coordinates for revision-backed questions.
use std::collections::BTreeMap;

use norn_api::{
    authz::ReadCapability,
    question_routes::{
        AdHocQuestions, QuestionSnapshot,
        revision::{self, ReadResource, RevisionAccess},
    },
    refusal::Refusal,
    scope::CellScope,
};
use norn_cell::{HostStore, engine::SqlEngine};
use norn_checker::metric::compute::QuestionPlan;
use norn_kernel::authz::{ActorKind, Binding, ResourceInput, UnboundProfile, VerifiedPrincipal};
#[cfg(test)]
pub(crate) use revision::governed;
pub use revision::{MAX_BUCKETS, MAX_ROWS};

/// Revision-backed metrics with the hosted read policy.
pub type DerivedQuestions = revision::DerivedQuestions<HostedAccess>;
/// The active revision and source frontier for one hosted request.
pub type DerivedRuntime<'a> = revision::DerivedRuntime<'a, HostedAccess>;

/// Map governed resources into the hosted authorizer.
#[derive(Default)]
pub struct HostedAccess;

impl RevisionAccess for HostedAccess {
    fn request(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        resource: ReadResource<'_>,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        let key = crate::policy::scope_key(scope);
        Ok(norn_kernel::authz::AccessRequest::new(
            &VerifiedPrincipal::new(actor, ActorKind::User, None, vec![], BTreeMap::new()),
            Some(key.clone()),
            crate::policy::capability_name(capability),
            crate::policy::READ_ACTION,
            ResourceInput {
                object_type: resource.object_type.into(),
                id: resource.id.into(),
                scope: key,
                attributes: resource.values.map_or_else(
                    crate::reads::collection_attributes,
                    crate::reads::row_attributes,
                ),
            },
            BTreeMap::new(),
            Binding::Unbound(UnboundProfile::HostedRead),
        ))
    }
    fn collection(
        &self,
        scope: &CellScope,
        actor: &str,
        capability: ReadCapability,
        object_type: &str,
    ) -> Result<norn_kernel::authz::AccessRequest, Refusal> {
        Ok(crate::policy::collection_access(
            scope,
            actor,
            capability,
            object_type,
        ))
    }
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EvaluationAt<'a> {
    #[serde(borrow)]
    question: &'a serde_json::value::RawValue,
    known_as_of: Option<u64>,
    now_ms: Option<u64>,
}

/// Route historical evaluation through the same admission, disclosure and engine
/// as live evaluation. Preserve the submitted question's exact number tokens.
pub(crate) fn with_evaluation_cutoff<E: SqlEngine>(
    request: &crate::server::Request<'_>,
    runtime: Option<&dyn AdHocQuestions<E>>,
    clock_ms: u64,
    serve: impl FnOnce(
        &crate::server::Request<'_>,
        Option<&dyn AdHocQuestions<E>>,
    ) -> crate::server::Response,
) -> crate::server::Response {
    let Some(runtime) =
        runtime.filter(|_| request.method == "POST" && request.path == "/v1/questions:evaluate")
    else {
        return serve(request, runtime);
    };
    let prepare = || -> Result<_, Refusal> {
        let mut query = crate::server::parse(
            request.query,
            &["orgId", "environmentId", "knownAsOf", "nowMs"],
        )?;
        let body: EvaluationAt<'_> = serde_json::from_str(request.body).map_err(|error| {
            Refusal::invalid(format!(
                "the request body is not a valid submission: {error}"
            ))
        })?;
        let mut coordinate = |name, body| match (query.remove(name), body) {
            (Some(_), Some(_)) => Err(Refusal::invalid(format!("{name} may be given once"))),
            (Some(value), None) => value.parse::<u64>().map(Some).map_err(|_error| {
                Refusal::invalid(format!("{name} must be a nonnegative integer"))
            }),
            (None, value) => Ok(value),
        };
        let frontier = coordinate("knownAsOf", body.known_as_of)?;
        let recorded_ms = coordinate("nowMs", body.now_ms)?;
        let Some(frontier) = frontier else {
            return if recorded_ms.is_some() {
                Err(Refusal::invalid("nowMs requires knownAsOf"))
            } else {
                Ok(None)
            };
        };
        let query = form_urlencoded::Serializer::new(String::new())
            .extend_pairs(query)
            .finish();
        let body = format!(r#"{{"question":{}}}"#, body.question.get());
        let pinned = PinnedEvaluation {
            frontier,
            recorded_ms,
            clock_ms,
        };
        Ok(Some((query, body, pinned)))
    };
    match prepare() {
        Ok(Some((query, body, pinned))) => {
            let snapshot = |store: &HostStore<E>, plan: &QuestionPlan, actor: &str| {
                pinned.snapshot(runtime, store, plan, actor)
            };
            let runtime =
                norn_api::analytics_routes::EngineQuestions::with_snapshot(runtime, &snapshot);
            serve(
                &crate::server::Request {
                    query: &query,
                    body: &body,
                    ..*request
                },
                Some(&runtime),
            )
        }
        Ok(None) => serve(request, Some(runtime)),
        Err(error) => crate::server::respond_at(Err(error), request.now),
    }
}

struct PinnedEvaluation {
    frontier: u64,
    recorded_ms: Option<u64>,
    clock_ms: u64,
}

impl PinnedEvaluation {
    fn snapshot<E: SqlEngine>(
        &self,
        runtime: &dyn AdHocQuestions<E>,
        store: &HostStore<E>,
        plan: &QuestionPlan,
        actor: &str,
    ) -> Result<QuestionSnapshot, Refusal> {
        use norn_cell::reactive::{DecodeBudget, ReactiveLimits};
        use norn_cell::{CellError, KnowledgeCutoff};
        use norn_kernel::LogicalTime;

        let limits = ReactiveLimits::from_profile(&norn_ir::ResourceLimitProfile::norn_limits_v1());
        let mut budget = DecodeBudget::new(&limits);
        let reader = store.read();
        let exhausted = || Refusal::from_compute(CellError::DependencyBudgetExceeded);
        let recorded = match (self.recorded_ms, plan.as_of_instant(), self.frontier) {
            (Some(ms), _, _) => ms,
            (None, Some((seconds, nanos)), _) if nanos.is_multiple_of(1_000_000) => {
                u64::try_from(seconds)
                    .ok()
                    .and_then(|seconds| seconds.checked_mul(1_000))
                    .and_then(|ms| ms.checked_add(u64::from(nanos / 1_000_000)))
                    .ok_or_else(|| Refusal::invalid("the AsOf instant is outside the cell clock"))?
            }
            (None, Some(_), _) => {
                return Err(Refusal::invalid(
                    "the AsOf instant must use millisecond precision",
                ));
            }
            (None, None, 0) => 0,
            (None, None, frontier) => {
                reader
                    .receipt_at_with_budget(frontier, &mut budget)
                    .map_err(Refusal::from_compute)?
                    .ok_or_else(exhausted)?
                    .body
                    .logical_time
            }
        };
        if recorded
            > self
                .clock_ms
                .max(reader.clock_floor().map_err(Refusal::from_compute)?)
        {
            return Err(Refusal::invalid("the knowledge cutoff is in the future"));
        }
        let cutoff = KnowledgeCutoff {
            frontier: self.frontier,
            recorded_at: LogicalTime::from_millis(recorded),
        };
        reader
            .historical_revision_with_budget(cutoff, &mut budget)
            .map_err(Refusal::from_compute)?
            .ok_or_else(exhausted)?;
        let mut snapshot =
            runtime.snapshot_at(store, plan, actor, Some((self.frontier, recorded)))?;
        snapshot.cutoff = Some(cutoff);
        Ok(snapshot)
    }
}
