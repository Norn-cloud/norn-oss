//! Scope-bound, bounded retention for caller-supplied optimization base plans.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, OnceLock, Weak};

use http::StatusCode;
use norn_cell::engine::SqlEngine;
use norn_cell::optimization::SolveError;
use norn_cell::optimization::solver::fork::{
    BasePlanRequest, MAX_FORK_CONSTRAINTS, OptimizationForkOverlay, SolvedBasePlan, session_json,
};

use super::solver::{invalid_problem, limit_refusal, receipt_to_response};
use super::{NornOptimizationResponse, OptimizeRequest};
use crate::authz::Authorizer;
use crate::host::DevHost;
use crate::refusal::{Refusal, RefusalCategory};

const RETAINED_BASES: usize = 16;
type PlanSlot = Arc<OnceLock<Result<Arc<SolvedBasePlan>, SolveError>>>;
static BASES: Mutex<VecDeque<Entry>> = Mutex::new(VecDeque::new());

#[derive(Clone, Copy, PartialEq, Eq)]
struct Revision {
    definitions: Option<u64>,
    snapshot: (u64, Option<(u64, u64)>),
}

#[derive(PartialEq, Eq)]
struct Key {
    scope: String,
    revision: Revision,
    digest: String,
}

impl Revision {
    fn current<E: SqlEngine>(host: &DevHost<E>) -> Result<Self, Refusal> {
        let cell = host.cell()?;
        let read = cell.owner().read();
        Ok(Self {
            definitions: read.active_definitions_version().map_err(Refusal::host)?,
            snapshot: read.snapshot_version().map_err(Refusal::host)?,
        })
    }
}

/// Weak host authority ensures dropped hosts cannot leave reusable cache entries.
struct Entry {
    key: Key,
    authority: Weak<dyn Authorizer>,
    plan: PlanSlot,
}

pub(super) fn run<E: SqlEngine>(
    host: &DevHost<E>,
    request: &OptimizeRequest,
) -> Result<NornOptimizationResponse, Refusal> {
    let mut legacy = request.clone();
    legacy.base_plan = None;
    legacy.base_plan_sha256 = None;
    legacy.overlay = None;
    if legacy != OptimizeRequest::default() {
        return Err(invalid_problem(
            "session and ordinary optimization fields cannot be combined",
        ));
    }
    let revision = Revision::current(host)?;
    let (digest, base, overlay) = match (
        &request.base_plan,
        &request.base_plan_sha256,
        &request.overlay,
    ) {
        (Some(input), None, None) => {
            let digest = BasePlanRequest::digest_of(input).map_err(solve_refusal)?;
            let slot = plan_slot(host, revision, &digest, true)?;
            let plan = slot
                .get_or_init(|| BasePlanRequest::from_json(input)?.solve())
                .as_ref()
                .map_err(solve_refusal)?;
            (digest, Arc::clone(plan), None)
        }
        (None, Some(digest), Some(overlay)) => {
            let slot = plan_slot(host, revision, digest, false)?;
            let plan = slot
                .get()
                .ok_or_else(missing_base)?
                .as_ref()
                .map_err(solve_refusal)?;
            let overlay = OptimizationForkOverlay::from_json(overlay).map_err(solve_refusal)?;
            (digest.clone(), Arc::clone(plan), Some(overlay))
        }
        _ => {
            return Err(invalid_problem(
                "provide basePlan to register, or basePlanSha256 and overlay to fork",
            ));
        }
    };
    let fork = if let Some(overlay) = overlay {
        if base
            .constraint_count()
            .saturating_add(overlay.extra_constraints.len())
            > MAX_FORK_CONSTRAINTS
        {
            return Err(limit_refusal("fork exceeds the effective constraint limit"));
        }
        Some(base.fork(&overlay).map_err(solve_refusal)?)
    } else {
        None
    };
    let receipt = fork
        .as_ref()
        .map_or_else(|| base.receipt(), |result| &result.receipt);
    let canonical = session_json(&digest, receipt, fork.as_ref()).map_err(Refusal::host)?;
    receipt_to_response(receipt, Some(canonical))
}

/// Keep in-flight initializations shared. A full registration can reuse a
/// previous revision's slot for the same scope, authority and content address.
fn plan_slot<E: SqlEngine>(
    host: &DevHost<E>,
    revision: Revision,
    digest: &str,
    insert: bool,
) -> Result<PlanSlot, Refusal> {
    if digest.len() != 64
        || !digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    {
        return Err(invalid_problem(
            "basePlanSha256 must be a lowercase SHA-256 digest",
        ));
    }
    let key = Key {
        scope: host.scope().key(),
        revision,
        digest: digest.to_owned(),
    };
    let authority = Arc::downgrade(&host.authorizer);
    let mut bases = BASES.lock().map_err(Refusal::host)?;
    bases.retain(|entry| entry.authority.strong_count() > 0);
    if let Some(index) = bases
        .iter()
        .position(|entry| entry.key == key && entry.authority.ptr_eq(&authority))
        && let Some(entry) = bases.remove(index)
    {
        let plan = Arc::clone(&entry.plan);
        bases.push_back(entry);
        return Ok(plan);
    }
    if !insert {
        return Err(missing_base());
    }
    let prior = bases
        .iter()
        .find(|entry| {
            entry.key.scope == key.scope
                && entry.key.digest == key.digest
                && entry.authority.ptr_eq(&authority)
        })
        .map(|entry| Arc::clone(&entry.plan));
    if bases.len() >= RETAINED_BASES {
        let evict = bases
            .iter()
            .position(|entry| entry.plan.get().is_some())
            .ok_or_else(|| limit_refusal("too many base plans are being initialized"))?;
        let _evicted = bases.remove(evict);
    }
    let plan = prior.unwrap_or_else(|| Arc::new(OnceLock::new()));
    bases.push_back(Entry {
        key,
        authority,
        plan: Arc::clone(&plan),
    });
    Ok(plan)
}

fn missing_base() -> Refusal {
    Refusal::new(
        StatusCode::CONFLICT,
        "optimize.base_plan.unavailable",
        "the base plan is unavailable in this cell revision",
        "register the base plan before submitting its digest and overlay",
    )
    .with_category(RefusalCategory::Conflict)
}

fn solve_refusal(error: impl std::fmt::Display) -> Refusal {
    invalid_problem(error.to_string())
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use std::collections::BTreeMap;

    use norn_cell::engine::NativeEngine;
    use norn_cell::{HostStore, Model};

    use super::*;
    use crate::authz::{AccessRequest, Operation, read_denied};
    use crate::optimize_routes::run_optimization;
    use crate::scope::{ScopeQuery, demo_scope};

    struct Readers;

    impl Authorizer for Readers {
        fn authorize(&self, req: &AccessRequest<'_>) -> Result<(), Refusal> {
            if matches!(req.operation, Operation::ReadDefinitions) && req.actor.is_some() {
                Ok(())
            } else {
                Err(read_denied())
            }
        }
    }

    fn demo_host() -> Result<DevHost<NativeEngine>, Box<dyn std::error::Error>> {
        let scope = demo_scope();
        let store = HostStore::open_in_memory(Model::from_definitions(&[], &[])?)?;
        let host =
            DevHost::from_store(store, scope, |_| BTreeMap::new()).map_err(|e| format!("{e:?}"))?;
        Ok(host.with_authorizer(Readers))
    }

    #[hegel::test(crate::hegel_cases(6))]
    fn optimize_route_shares_an_immutable_base_in_the_authorized_scope(tc: hegel::TestCase) {
        let upper = tc.draw(crate::ints::<u32>(0, 20));
        let capacity = tc.draw(crate::ints::<u32>(0, 20));
        let fork_capacity = tc.draw(crate::ints::<u32>(0, 20));
        let optimum = |cap: u32| f64::from(upper.min(cap).saturating_mul(2));
        let near = |got: Option<f64>, want: f64| got.is_some_and(|got| (got - want).abs() < 1e-6);
        let check = || -> Result<(), Box<dyn std::error::Error>> {
            fn code<T>(r: Result<T, Refusal>) -> Option<u16> {
                r.err().map(|e| e.status)
            }
            let schema =
                serde_json::to_value(<OptimizeRequest as utoipa::PartialSchema>::schema())?;
            for field in ["basePlan", "basePlanSha256", "overlay"] {
                assert!(schema.pointer(&format!("/properties/{field}")).is_none());
            }
            let base_in = format!(
                r#"{{"variables":[{{"name":"units","upper":{upper}}}],"constraints":[{{"name":"capacity","sense":"le","rhs":{capacity},"terms":{{"units":1}}}}],"objective":{{"sense":"max","terms":{{"units":2}}}}}}"#
            );
            let host = demo_host()?;
            let scope = ScopeQuery {
                org_id: Some("org_demo".into()),
                environment_id: Some("dev".into()),
            };
            let err_s = |e: Refusal| format!("{e:?}");
            let ord: OptimizeRequest = serde_json::from_str(&base_in)?;
            let legacy = run_optimization(&host, &scope, Some("reader-a"), &ord).map_err(err_s)?;
            let reg: OptimizeRequest =
                serde_json::from_str(&format!(r#"{{"basePlan":{base_in}}}"#))?;
            let resp = run_optimization(&host, &scope, Some("reader-a"), &reg).map_err(err_s)?;
            assert_eq!(resp.receipt_sha256, legacy.receipt_sha256);
            assert!(near(resp.objective_value, optimum(capacity)));
            let base: serde_json::Value =
                serde_json::from_str(&resp.to_canonical_json().map_err(err_s)?)?;
            let digest = base["basePlanSha256"]
                .as_str()
                .ok_or("missing base digest")?;
            let rev = Revision::current(&host).map_err(err_s)?;
            let next_rev = Revision {
                snapshot: (rev.snapshot.0.saturating_add(1), rev.snapshot.1),
                ..rev
            };
            let retained = plan_slot(&host, rev, digest, false).map_err(err_s)?;
            assert_eq!(code(plan_slot(&host, next_rev, digest, false)), Some(409));
            let next = plan_slot(&host, next_rev, digest, true).map_err(err_s)?;
            assert!(Arc::ptr_eq(&retained, &next));
            let fork_raw = format!(
                r#"{{"basePlanSha256":"{digest}","overlay":{{"rhsOverrides":{{"capacity":{fork_capacity}}}}}}}"#
            );
            let fork: OptimizeRequest = serde_json::from_str(&fork_raw)?;
            let resp = run_optimization(&host, &scope, Some("reader-b"), &fork).map_err(err_s)?;
            let res: serde_json::Value =
                serde_json::from_str(&resp.to_canonical_json().map_err(err_s)?)?;
            let delta = res["diff"]["objectiveDelta"].as_f64();
            assert!(near(resp.objective_value, optimum(fork_capacity)));
            assert!(near(delta, optimum(fork_capacity) - optimum(capacity)));
            let anonymous = run_optimization(&host, &scope, None, &fork);
            assert_eq!(code(anonymous), Some(403));
            let other = demo_host()?;
            let stale = run_optimization(&other, &scope, Some("reader-b"), &fork);
            assert_eq!(code(stale), Some(409));
            Ok(())
        };
        check().expect("boundary law");
    }
}
