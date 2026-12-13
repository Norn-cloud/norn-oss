//! Integration tests for `norn_api::optimize_routes` and `norn_api::compose_routes`.

use hegel::generators as gs;
use std::collections::BTreeMap;

use norn_api::authz::{AccessRequest, Authorizer, Operation};
use norn_api::compose_routes::{ComposeHttpRequest, compose_questions};
use norn_api::host::DevHost;
use norn_api::optimize_routes::{OptimizeRequest, run_optimization};
use norn_api::refusal::Refusal;
use norn_cell::engine::NativeEngine;
use norn_cell::{HostStore, Model};

struct AllowReaders;

impl Authorizer for AllowReaders {
    fn authorize(&self, req: &AccessRequest<'_>) -> Result<(), Refusal> {
        if matches!(req.operation, Operation::ReadDefinitions) && req.actor.is_some() {
            Ok(())
        } else {
            Err(norn_api::authz::read_denied())
        }
    }
}

fn demo_host() -> Result<DevHost<NativeEngine>, Box<dyn std::error::Error>> {
    let scope = crate::cell_fixture::demo_scope();
    let store = HostStore::open_in_memory(Model::from_definitions(&[], &[])?)?;
    let host = DevHost::from_store(store, scope, |_cmd| BTreeMap::new())
        .map_err(|err| format!("{err:?}"))?
        .with_authorizer(AllowReaders);
    Ok(host)
}

fn ref_pair<T>(res: Result<T, Refusal>) -> Option<(u16, String)> {
    res.err().map(|e| (e.status, e.code))
}

#[hegel::test(crate::hegel_cases(16))]
fn read_services_admit_only_named_actors_in_the_host_scope(tc: hegel::TestCase) {
    let (named, org_ok, env_ok) = (
        tc.draw(gs::booleans()),
        tc.draw(gs::booleans()),
        tc.draw(gs::booleans()),
    );
    let host = demo_host().unwrap();
    let scope = crate::cell_fixture::query_scope(
        Some(if org_ok { "org_demo" } else { "org_other" }),
        Some(if env_ok { "dev" } else { "prod" }),
    );
    let actor = named.then_some("alice");
    let milp: OptimizeRequest = serde_json::from_str(
        r#"{"kind":"milp","variables":[{"name":"x","kind":"binary","lower":0,"upper":1},{"name":"y","kind":"integer","lower":0,"upper":5}],"constraints":[{"name":"budget","sense":"le","rhs":4.0,"terms":{"x":2.0,"y":1.0}}],"stages":[{"tier":"operational_target","label":"primary","sense":"maximize","constant":0.0,"epsilonTolerance":0.0,"terms":{"x":5.0,"y":2.0}}],"decisionEconomics":{"decisionId":"dispatch.alert","kind":"bayes_optimal_threshold","falsePositiveCost":10.0,"falseNegativeCost":90.0,"threshold":0.1}}"#,
    )
    .unwrap();
    let compose: ComposeHttpRequest =
        serde_json::from_str(r#"{"sql":"SELECT 1","inputs":[]}"#).unwrap();
    let denied = ref_pair::<()>(Err(norn_api::authz::read_denied()));
    let allowed = named && org_ok && env_ok;
    let optimized = ref_pair(run_optimization(&host, &scope, actor, &milp));
    let composed = ref_pair(compose_questions(&host, &scope, actor, &compose));
    assert_eq!(optimized == denied, !allowed);
    assert_eq!(composed == denied, !allowed);
    assert_eq!(optimized.is_none(), allowed);
}
