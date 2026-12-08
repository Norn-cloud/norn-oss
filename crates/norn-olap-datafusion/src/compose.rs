//! Sandboxed `DataFusion` planning, semantic checking, and execution for
//! governed multi-view SQL post-processing (#76).

mod exec;
mod expr_check;
mod plan_check;

pub use exec::{compose_views, compose_views_async};
pub use plan_check::check_compose_plan;

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::compose_views;
    use norn_cell::compose::*;
    use serde_json::json;

    fn col(
        name: &str,
        currency: Option<&str>,
        unit: Option<&str>,
        additivity: ComposeAdditivity,
        is_key: bool,
    ) -> ComposeColumnMeta {
        ComposeColumnMeta {
            name: name.to_owned(),
            currency: currency.map(str::to_owned),
            unit: unit.map(str::to_owned),
            additivity,
            is_key,
        }
    }

    fn row(pairs: &[(&str, serde_json::Value)]) -> BTreeMap<String, serde_json::Value> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect()
    }

    fn forecast_view(snapshot_seq: u64) -> ComposeInputView {
        ComposeInputView {
            view_name: "forecast".to_owned(),
            snapshot_seq,
            read_receipt_sha256: "aa".repeat(32),
            columns: vec![
                col("week", None, None, ComposeAdditivity::NonAdditive, true),
                col(
                    "egp_minor",
                    Some("EGP"),
                    None,
                    ComposeAdditivity::Additive,
                    false,
                ),
                col(
                    "ending_cash_balance",
                    Some("EGP"),
                    None,
                    ComposeAdditivity::SemiAdditive,
                    false,
                ),
            ],
            rows: vec![
                row(&[
                    ("week", json!(1)),
                    ("egp_minor", json!(1000)),
                    ("ending_cash_balance", json!(5000)),
                ]),
                row(&[
                    ("week", json!(2)),
                    ("egp_minor", json!(1500)),
                    ("ending_cash_balance", json!(6500)),
                ]),
            ],
        }
    }

    fn actuals_view(snapshot_seq: u64) -> ComposeInputView {
        ComposeInputView {
            view_name: "actuals".to_owned(),
            snapshot_seq,
            read_receipt_sha256: "bb".repeat(32),
            columns: vec![
                col("week", None, None, ComposeAdditivity::NonAdditive, true),
                col(
                    "actual_low_minor",
                    Some("EGP"),
                    None,
                    ComposeAdditivity::Additive,
                    false,
                ),
                col(
                    "usd_minor",
                    Some("USD"),
                    None,
                    ComposeAdditivity::Additive,
                    false,
                ),
            ],
            rows: vec![
                row(&[
                    ("week", json!(1)),
                    ("actual_low_minor", json!(900)),
                    ("usd_minor", json!(30)),
                ]),
                row(&[
                    ("week", json!(2)),
                    ("actual_low_minor", json!(1400)),
                    ("usd_minor", json!(45)),
                ]),
            ],
        }
    }

    fn valid_left_join_and_lag_window_produces_honest_receipt() {
        let sql = "SELECT f.week, a.actual_low_minor - LAG(a.actual_low_minor) OVER (ORDER BY f.week) AS wow_delta FROM forecast f LEFT JOIN actuals a ON f.week = a.week ORDER BY f.week";
        let receipt = compose_views(
            &[forecast_view(42), actuals_view(42)],
            sql,
            ComposeLimits::default(),
        );
        assert!(receipt.is_ok(), "unexpected refusal: {receipt:?}");
        if let Ok(r) = receipt {
            assert_eq!(r.snapshot_seq, 42);
            assert!(r.derived_sql);
            assert_eq!(r.plan_sha256.len(), 64);
            assert_eq!(r.row_count, 2);
            assert_eq!(
                r.rows.get(1).and_then(|m| m.get("wow_delta")),
                Some(&json!(500))
            );
        }
    }

    fn refuses_snapshot_skew_unit_mismatch_non_additive_sum_fan_out_and_ddl() {
        let skew = compose_views(
            &[forecast_view(42), actuals_view(43)],
            "SELECT week FROM forecast",
            ComposeLimits::default(),
        );
        assert_eq!(
            skew.err().map(|e| e.code),
            Some(COMPOSE_SNAPSHOT_SKEW.to_owned())
        );

        let mix = compose_views(
            &[forecast_view(42), actuals_view(42)],
            "SELECT f.egp_minor + a.usd_minor AS bad FROM forecast f JOIN actuals a ON f.week = a.week",
            ComposeLimits::default(),
        );
        assert_eq!(
            mix.err().map(|e| e.code),
            Some(COMPOSE_SEMANTIC_UNIT_MISMATCH.to_owned())
        );

        let semi = compose_views(
            &[forecast_view(42)],
            "SELECT SUM(ending_cash_balance) AS total_cash FROM forecast",
            ComposeLimits::default(),
        );
        assert_eq!(
            semi.err().map(|e| e.code),
            Some(COMPOSE_SEMANTIC_NON_ADDITIVE_SUM.to_owned())
        );

        let orders = ComposeInputView {
            view_name: "orders".to_owned(),
            snapshot_seq: 7,
            read_receipt_sha256: "cc".repeat(32),
            columns: vec![
                col("order_id", None, None, ComposeAdditivity::NonAdditive, true),
                col("cust_id", None, None, ComposeAdditivity::NonAdditive, false),
                col("amt", Some("USD"), None, ComposeAdditivity::Additive, false),
            ],
            rows: vec![row(&[
                ("order_id", json!(1)),
                ("cust_id", json!(10)),
                ("amt", json!(100)),
            ])],
        };
        let payments = ComposeInputView {
            view_name: "payments".to_owned(),
            snapshot_seq: 7,
            read_receipt_sha256: "dd".repeat(32),
            columns: vec![
                col("pay_id", None, None, ComposeAdditivity::NonAdditive, true),
                col("cust_id", None, None, ComposeAdditivity::NonAdditive, false),
            ],
            rows: vec![row(&[("pay_id", json!(1)), ("cust_id", json!(10))])],
        };
        let fanout = compose_views(
            &[orders, payments],
            "SELECT o.cust_id, SUM(o.amt) AS s FROM orders o JOIN payments p ON o.cust_id = p.cust_id GROUP BY o.cust_id",
            ComposeLimits::default(),
        );
        assert_eq!(
            fanout.err().map(|e| e.code),
            Some(COMPOSE_SEMANTIC_FAN_OUT_JOIN.to_owned())
        );

        let ddl = compose_views(
            &[forecast_view(42)],
            "DROP TABLE forecast",
            ComposeLimits::default(),
        );
        assert_eq!(
            ddl.err().map(|e| e.code),
            Some(COMPOSE_SQL_NOT_READ_ONLY.to_owned())
        );
    }

    #[test]
    fn compose_contract_cases() {
        let cases: [fn(); 2] = [
            valid_left_join_and_lag_window_produces_honest_receipt,
            refuses_snapshot_skew_unit_mismatch_non_additive_sum_fan_out_and_ddl,
        ];
        let mut ran = 0_usize;
        for case in cases {
            case();
            ran += 1;
        }
        assert_eq!(ran, cases.len());
    }
}
