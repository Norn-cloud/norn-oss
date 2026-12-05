//! Integration tests for `norn_api::optimize_routes` and `norn_api::compose_routes`.

use std::collections::BTreeMap;

use norn_api::authz::{AccessRequest, Authorizer, Operation};
use norn_api::compose_routes::{ComposeHttpRequest, compose_questions};
use norn_api::host::DevHost;
use norn_api::optimize_routes::{OptimizeRequest, run_optimization};
use norn_api::refusal::Refusal;
use norn_api::scope::{CellScope, ScopeQuery};
use norn_cell::engine::NativeEngine;
use norn_cell::{CellStore, Model};

struct AllowReaders;

impl Authorizer for AllowReaders {
    fn authorize(&self, request: &AccessRequest<'_>) -> Result<(), Refusal> {
        if matches!(request.operation, Operation::ReadDefinitions) && request.actor.is_some() {
            Ok(())
        } else {
            Err(norn_api::authz::read_denied())
        }
    }
}

fn demo_host() -> Result<(DevHost<NativeEngine>, ScopeQuery), Box<dyn std::error::Error>> {
    let scope = CellScope {
        org_id: "org_demo".into(),
        environment_id: "dev".into(),
    };
    let store = CellStore::open_in_memory(Model::from_definitions(&[], &[])?)?;
    let host = DevHost::from_store(store, scope.clone(), |_cmd| BTreeMap::new())
        .map_err(|err| format!("{err:?}"))?
        .with_authorizer(AllowReaders);
    let query = ScopeQuery {
        org_id: Some(scope.org_id),
        environment_id: Some(scope.environment_id),
    };
    Ok((host, query))
}

fn ref_pair<T>(res: Result<T, Refusal>) -> Option<(u16, String)> {
    res.err().map(|e| (e.status, e.code))
}

#[test]
fn optimize_service_solves_milp_accepts_derived_economics_and_fails_closed()
-> Result<(), Box<dyn std::error::Error>> {
    let (host, scope) = demo_host()?;
    let milp: OptimizeRequest = serde_json::from_str(
        r#"{"kind":"milp","variables":[{"name":"x","kind":"binary","lower":0,"upper":1},{"name":"y","kind":"integer","lower":0,"upper":5}],"constraints":[{"name":"budget","sense":"le","rhs":4.0,"terms":{"x":2.0,"y":1.0}}],"stages":[{"tier":"operational_target","label":"primary","sense":"maximize","constant":0.0,"epsilonTolerance":0.0,"terms":{"x":5.0,"y":2.0}}],"decisionEconomics":{"decisionId":"dispatch.alert","kind":"bayes_optimal_threshold","falsePositiveCost":10.0,"falseNegativeCost":90.0,"threshold":0.1}}"#,
    )?;
    let res =
        run_optimization(&host, &scope, Some("alice"), &milp).map_err(|e| format!("{e:?}"))?;
    assert_eq!(res.status, "optimal");
    assert_eq!(res.receipt_sha256.as_ref().map(String::len), Some(64));
    assert_eq!(res.objective_value, Some(9.0));
    assert_eq!(
        res.economics_policy.as_ref().and_then(|p| p.threshold),
        Some(0.1)
    );
    assert_eq!(
        ref_pair(run_optimization(&host, &scope, None, &milp)).map(|p| p.0),
        Some(403)
    );
    let foreign = ScopeQuery {
        org_id: Some("org_other".into()),
        environment_id: Some("dev".into()),
    };
    assert_eq!(
        ref_pair(run_optimization(&host, &foreign, Some("alice"), &milp)).map(|p| p.0),
        Some(403)
    );
    assert!(
        serde_json::from_str::<OptimizeRequest>(r#"{"kind":"lp","unexpectedField":true}"#).is_err()
    );
    let undeclared: OptimizeRequest =
        serde_json::from_str(r#"{"kind":"economics","decisionId":"auto.naive"}"#)?;
    assert_eq!(
        ref_pair(run_optimization(&host, &scope, Some("alice"), &undeclared)),
        Some((422, "optimize.economics.undeclared_asymmetric_risk".into()))
    );
    Ok(())
}

#[test]
fn compose_service_enforces_authz_semantics_and_feature_gate()
-> Result<(), Box<dyn std::error::Error>> {
    let (host, scope) = demo_host()?;
    let (h_a, h_b) = ("aa".repeat(32), "bb".repeat(32));
    let valid: ComposeHttpRequest = serde_json::from_str(&format!(
        r#"{{"sql":"SELECT f.week, f.egp_minor - a.actual_minor AS variance FROM forecast f JOIN actuals a ON f.week = a.week ORDER BY f.week","inputs":[{{"viewName":"forecast","snapshotSeq":42,"readReceiptSha256":"{h_a}","columns":[{{"name":"week","additivity":"non_additive","isKey":true}},{{"name":"egp_minor","currency":"EGP","additivity":"additive"}},{{"name":"ending_cash","currency":"EGP","additivity":"semi_additive"}}],"rows":[{{"week":1,"egp_minor":1000,"ending_cash":5000}}]}},{{"viewName":"actuals","snapshotSeq":42,"readReceiptSha256":"{h_b}","columns":[{{"name":"week","additivity":"non_additive","isKey":true}},{{"name":"actual_minor","currency":"EGP","additivity":"additive"}},{{"name":"usd_minor","currency":"USD","additivity":"additive"}}],"rows":[{{"week":1,"actual_minor":900,"usd_minor":30}}]}}]}}"#,
    ))?;
    assert_eq!(
        ref_pair(compose_questions(&host, &scope, None, &valid)).map(|p| p.0),
        Some(403)
    );

    #[cfg(feature = "datafusion")]
    {
        let receipt = compose_questions(&host, &scope, Some("alice"), &valid)
            .map_err(|e| format!("{e:?}"))?;
        assert_eq!(
            (receipt.snapshot_seq, receipt.derived_sql, receipt.row_count),
            (42, true, 1)
        );
        assert_eq!(
            receipt.rows.first().and_then(|r| r.get("variance")),
            Some(&serde_json::json!(100))
        );

        let mut skew = valid.clone();
        if let Some(second) = skew.inputs.get_mut(1) {
            second.snapshot_seq = 43;
        }
        let mut unit_mix = valid.clone();
        unit_mix.sql = "SELECT f.egp_minor + a.usd_minor AS bad FROM forecast f JOIN actuals a ON f.week = a.week".into();
        let mut semi_sum = valid;
        semi_sum.sql = "SELECT SUM(ending_cash) AS bad FROM forecast".into();
        let (h_c, h_d) = ("cc".repeat(32), "dd".repeat(32));
        let fanout: ComposeHttpRequest = serde_json::from_str(&format!(
            r#"{{"sql":"SELECT o.cust_id, SUM(o.amt) AS s FROM orders o JOIN payments p ON o.cust_id = p.cust_id GROUP BY o.cust_id","inputs":[{{"viewName":"orders","snapshotSeq":7,"readReceiptSha256":"{h_c}","columns":[{{"name":"order_id","additivity":"non_additive","isKey":true}},{{"name":"cust_id","additivity":"non_additive"}},{{"name":"amt","currency":"USD","additivity":"additive"}}],"rows":[{{"order_id":1,"cust_id":10,"amt":100}}]}},{{"viewName":"payments","snapshotSeq":7,"readReceiptSha256":"{h_d}","columns":[{{"name":"pay_id","additivity":"non_additive","isKey":true}},{{"name":"cust_id","additivity":"non_additive"}}],"rows":[{{"pay_id":1,"cust_id":10}}]}}]}}"#,
        ))?;
        for (req, code) in [
            (skew, "compose.snapshot.skew"),
            (unit_mix, "compose.semantic.unit_mismatch"),
            (semi_sum, "compose.semantic.non_additive_sum"),
            (fanout, "compose.semantic.fan_out_join"),
        ] {
            assert_eq!(
                ref_pair(compose_questions(&host, &scope, Some("alice"), &req)),
                Some((422, code.into()))
            );
        }
    }

    #[cfg(not(feature = "datafusion"))]
    assert_eq!(
        ref_pair(compose_questions(&host, &scope, Some("alice"), &valid)),
        Some((501, "compose.engine.unavailable".into()))
    );

    Ok(())
}
