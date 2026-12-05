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

fn refusal_pair<T>(res: Result<T, Refusal>) -> Option<(u16, String)> {
    res.err().map(|e| (e.status, e.code))
}

#[test]
fn optimize_service_solves_milp_accepts_derived_economics_and_fails_closed()
-> Result<(), Box<dyn std::error::Error>> {
    let (host, scope) = demo_host()?;
    let milp: OptimizeRequest = serde_json::from_str(concat!(
        r#"{"kind":"milp","variables":["#,
        r#"{"name":"x","kind":"binary","lower":0,"upper":1},"#,
        r#"{"name":"y","kind":"integer","lower":0,"upper":5}],"#,
        r#""constraints":[{"name":"budget","sense":"le","rhs":4.0,"terms":{"x":2.0,"y":1.0}}],"#,
        r#""stages":[{"tier":"operational_target","label":"primary","sense":"maximize","#,
        r#""constant":0.0,"epsilonTolerance":0.0,"terms":{"x":5.0,"y":2.0}}],"#,
        r#""decisionEconomics":{"decisionId":"dispatch.alert","kind":"bayes_optimal_threshold","#,
        r#""falsePositiveCost":10.0,"falseNegativeCost":90.0,"threshold":0.1}}"#,
    ))?;
    let res =
        run_optimization(&host, &scope, Some("alice"), &milp).map_err(|err| format!("{err:?}"))?;
    assert_eq!(res.status, "optimal");
    assert_eq!(res.receipt_sha256.as_ref().map(String::len), Some(64));
    assert_eq!(res.objective_value, Some(9.0));
    assert_eq!(
        res.economics_policy.as_ref().and_then(|p| p.threshold),
        Some(0.1)
    );
    assert_eq!(
        refusal_pair(run_optimization(&host, &scope, None, &milp)).map(|p| p.0),
        Some(403)
    );
    let foreign = ScopeQuery {
        org_id: Some("org_other".into()),
        environment_id: Some("dev".into()),
    };
    assert_eq!(
        refusal_pair(run_optimization(&host, &foreign, Some("alice"), &milp)).map(|p| p.0),
        Some(403)
    );
    assert!(
        serde_json::from_str::<OptimizeRequest>(r#"{"kind":"lp","unexpectedField":true}"#).is_err()
    );
    let undeclared: OptimizeRequest =
        serde_json::from_str(r#"{"kind":"economics","decisionId":"auto.naive"}"#)?;
    assert_eq!(
        refusal_pair(run_optimization(&host, &scope, Some("alice"), &undeclared)),
        Some((422, "optimize.economics.undeclared_asymmetric_risk".into()))
    );
    Ok(())
}

#[test]
fn compose_service_enforces_authz_semantics_and_feature_gate()
-> Result<(), Box<dyn std::error::Error>> {
    let (host, scope) = demo_host()?;
    let (h_a, h_b) = ("aa".repeat(32), "bb".repeat(32));
    let valid: ComposeHttpRequest = serde_json::from_str(&format!(concat!(
        r#"{{"sql":"SELECT f.week, f.egp_minor - a.actual_minor AS variance FROM forecast f "#,
        r#"JOIN actuals a ON f.week = a.week ORDER BY f.week","inputs":["#,
        r#"{{"viewName":"forecast","snapshotSeq":42,"readReceiptSha256":"{h_a}","columns":["#,
        r#"{{"name":"week","additivity":"non_additive","isKey":true}},"#,
        r#"{{"name":"egp_minor","currency":"EGP","additivity":"additive"}},"#,
        r#"{{"name":"ending_cash","currency":"EGP","additivity":"semi_additive"}}],"#,
        r#""rows":[{{"week":1,"egp_minor":1000,"ending_cash":5000}}]}},"#,
        r#"{{"viewName":"actuals","snapshotSeq":42,"readReceiptSha256":"{h_b}","columns":["#,
        r#"{{"name":"week","additivity":"non_additive","isKey":true}},"#,
        r#"{{"name":"actual_minor","currency":"EGP","additivity":"additive"}},"#,
        r#"{{"name":"usd_minor","currency":"USD","additivity":"additive"}}],"#,
        r#""rows":[{{"week":1,"actual_minor":900,"usd_minor":30}}]}}]}}"#,
    ),))?;
    assert_eq!(
        refusal_pair(compose_questions(&host, &scope, None, &valid)).map(|p| p.0),
        Some(403)
    );

    #[cfg(feature = "datafusion")]
    {
        let receipt = compose_questions(&host, &scope, Some("alice"), &valid)
            .map_err(|err| format!("{err:?}"))?;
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
        assert_eq!(
            refusal_pair(compose_questions(&host, &scope, Some("alice"), &skew)),
            Some((422, "compose.snapshot.skew".into()))
        );

        let mut unit_mix = valid.clone();
        unit_mix.sql = "SELECT f.egp_minor + a.usd_minor AS bad FROM forecast f JOIN actuals a ON f.week = a.week".into();
        assert_eq!(
            refusal_pair(compose_questions(&host, &scope, Some("alice"), &unit_mix)),
            Some((422, "compose.semantic.unit_mismatch".into()))
        );

        let mut semi_sum = valid;
        semi_sum.sql = "SELECT SUM(ending_cash) AS bad FROM forecast".into();
        assert_eq!(
            refusal_pair(compose_questions(&host, &scope, Some("alice"), &semi_sum)),
            Some((422, "compose.semantic.non_additive_sum".into()))
        );

        let (h_c, h_d) = ("cc".repeat(32), "dd".repeat(32));
        let fanout: ComposeHttpRequest = serde_json::from_str(&format!(concat!(
            r#"{{"sql":"SELECT o.cust_id, SUM(o.amt) AS s FROM orders o JOIN payments p ON o.cust_id = p.cust_id GROUP BY o.cust_id","inputs":["#,
            r#"{{"viewName":"orders","snapshotSeq":7,"readReceiptSha256":"{h_c}","columns":["#,
            r#"{{"name":"order_id","additivity":"non_additive","isKey":true}},"#,
            r#"{{"name":"cust_id","additivity":"non_additive"}},"#,
            r#"{{"name":"amt","currency":"USD","additivity":"additive"}}],"rows":[{{"order_id":1,"cust_id":10,"amt":100}}]}},"#,
            r#"{{"viewName":"payments","snapshotSeq":7,"readReceiptSha256":"{h_d}","columns":["#,
            r#"{{"name":"pay_id","additivity":"non_additive","isKey":true}},"#,
            r#"{{"name":"cust_id","additivity":"non_additive"}}],"rows":[{{"pay_id":1,"cust_id":10}}]}}]}}"#,
        ),))?;
        assert_eq!(
            refusal_pair(compose_questions(&host, &scope, Some("alice"), &fanout)),
            Some((422, "compose.semantic.fan_out_join".into()))
        );
    }

    #[cfg(not(feature = "datafusion"))]
    assert_eq!(
        refusal_pair(compose_questions(&host, &scope, Some("alice"), &valid)),
        Some((501, "compose.engine.unavailable".into()))
    );

    Ok(())
}
