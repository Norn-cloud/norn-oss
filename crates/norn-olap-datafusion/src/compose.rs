//! Sandboxed `DataFusion` planning, semantic checking, and execution for
//! governed multi-view SQL post-processing (#76).

mod exec;
mod expr_check;
mod plan_check;

pub use exec::{compose_views, compose_views_async};
pub use plan_check::check_compose_plan;

#[cfg(test)]
mod tests {
    use super::compose_views;
    use norn_cell::compose::ComposeAdditivity::{Additive, NonAdditive, SemiAdditive};
    use norn_cell::compose::{
        COMPOSE_SEMANTIC_FAN_OUT_JOIN, COMPOSE_SEMANTIC_NON_ADDITIVE_SUM,
        COMPOSE_SEMANTIC_UNIT_MISMATCH, COMPOSE_SNAPSHOT_SKEW, COMPOSE_SQL_NOT_READ_ONLY,
        ComposeAdditivity, ComposeColumnMeta, ComposeInputView, ComposeLimits,
    };
    use serde_json::json;

    type Col<'a> = (&'a str, Option<&'a str>, ComposeAdditivity);

    fn view(name: &str, seq: u64, cols: &[Col<'_>], rows: &[&[i64]]) -> ComposeInputView {
        let meta = |(index, (name, currency, additivity)): (usize, &Col<'_>)| ComposeColumnMeta {
            name: (*name).to_owned(),
            currency: currency.map(str::to_owned),
            unit: None,
            additivity: *additivity,
            is_key: index == 0,
        };
        let cell = |((name, ..), value): (&Col<'_>, &i64)| ((*name).to_owned(), json!(value));
        ComposeInputView {
            view_name: name.to_owned(),
            snapshot_seq: seq,
            read_receipt_sha256: "ab".repeat(32),
            columns: cols.iter().enumerate().map(meta).collect(),
            rows: rows
                .iter()
                .map(|row| cols.iter().zip(*row).map(cell).collect())
                .collect(),
        }
    }

    fn forecast(seq: u64) -> ComposeInputView {
        let egp = Some("EGP");
        let cols = [("week", None, NonAdditive), ("egp_minor", egp, Additive)];
        let cols = [cols[0], cols[1], ("ending_cash_balance", egp, SemiAdditive)];
        view(
            "forecast",
            seq,
            &cols,
            &[&[1, 1000, 5000], &[2, 1500, 6500]],
        )
    }

    fn actuals(seq: u64) -> ComposeInputView {
        let (egp, usd) = (Some("EGP"), Some("USD"));
        let cols = [
            ("week", None, NonAdditive),
            ("actual_low_minor", egp, Additive),
        ];
        let cols = [cols[0], cols[1], ("usd_minor", usd, Additive)];
        view("actuals", seq, &cols, &[&[1, 900, 30], &[2, 1400, 45]])
    }

    #[test]
    fn compose_receipts_and_refusals() {
        let sql = "SELECT f.week, a.actual_low_minor - LAG(a.actual_low_minor) OVER (ORDER BY f.week) AS wow_delta FROM forecast f LEFT JOIN actuals a ON f.week = a.week ORDER BY f.week";
        let r = compose_views(&[forecast(42), actuals(42)], sql, ComposeLimits::default()).unwrap();
        assert_eq!(
            (
                r.snapshot_seq,
                r.derived_sql,
                r.plan_sha256.len(),
                r.row_count
            ),
            (42, true, 64, 2)
        );
        assert_eq!(
            r.rows.get(1).and_then(|m| m.get("wow_delta")),
            Some(&json!(500))
        );
        let key = |name| (name, None, NonAdditive);
        let orders = [
            key("order_id"),
            key("cust_id"),
            ("amt", Some("USD"), Additive),
        ];
        let orders = view("orders", 7, &orders, &[&[1, 10, 100]]);
        let payments = view("payments", 7, &[key("pay_id"), key("cust_id")], &[&[1, 10]]);
        let cases = [
            (
                vec![forecast(42), actuals(43)],
                "SELECT week FROM forecast",
                COMPOSE_SNAPSHOT_SKEW,
            ),
            (
                vec![forecast(42), actuals(42)],
                "SELECT f.egp_minor + a.usd_minor AS bad FROM forecast f JOIN actuals a ON f.week = a.week",
                COMPOSE_SEMANTIC_UNIT_MISMATCH,
            ),
            (
                vec![forecast(42)],
                "SELECT SUM(ending_cash_balance) AS total_cash FROM forecast",
                COMPOSE_SEMANTIC_NON_ADDITIVE_SUM,
            ),
            (
                vec![orders, payments],
                "SELECT o.cust_id, SUM(o.amt) AS s FROM orders o JOIN payments p ON o.cust_id = p.cust_id GROUP BY o.cust_id",
                COMPOSE_SEMANTIC_FAN_OUT_JOIN,
            ),
            (
                vec![forecast(42)],
                "DROP TABLE forecast",
                COMPOSE_SQL_NOT_READ_ONLY,
            ),
        ];
        for (views, sql, code) in cases {
            let refusal = compose_views(&views, sql, ComposeLimits::default()).unwrap_err();
            assert_eq!(refusal.code, code, "{sql}");
        }
    }
}
