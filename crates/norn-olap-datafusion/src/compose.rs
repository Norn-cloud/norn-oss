//! Sandboxed `DataFusion` planning, semantic checking, and execution for
//! governed multi-view SQL post-processing (#76).

mod exec;
mod expr_check;
mod plan_check;

pub use exec::{compose_views, compose_views_async};
pub use plan_check::check_compose_plan;

#[cfg(test)]
#[rustfmt::skip]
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
        ComposeInputView {
            view_name: name.to_owned(), snapshot_seq: seq, read_receipt_sha256: "ab".repeat(32),
            columns: cols.iter().enumerate().map(|(i, (n, c, a))| ComposeColumnMeta {
                name: (*n).to_owned(), currency: c.map(str::to_owned), unit: None, additivity: *a, is_key: i == 0,
            }).collect(),
            rows: rows.iter().map(|r| cols.iter().zip(*r).map(|((n, ..), v)| ((*n).to_owned(), json!(v))).collect()).collect(),
        }
    }

    fn forecast(seq: u64) -> ComposeInputView {
        view("forecast", seq, &[("week", None, NonAdditive), ("egp_minor", Some("EGP"), Additive), ("ending_cash_balance", Some("EGP"), SemiAdditive)], &[&[1, 1000, 5000], &[2, 1500, 6500]])
    }

    fn actuals(seq: u64) -> ComposeInputView {
        view("actuals", seq, &[("week", None, NonAdditive), ("actual_low_minor", Some("EGP"), Additive), ("usd_minor", Some("USD"), Additive)], &[&[1, 900, 30], &[2, 1400, 45]])
    }

    #[test]
    fn compose_receipts_and_refusals() {
        norn_testkit::assert_hegel(6, |tc| {
            use norn_testkit::hegel::generators as gs;
            let generated = tc.draw(gs::integers::<u64>().min_value(1).max_value(9_999));
    
                let sql = "SELECT f.week, a.actual_low_minor - LAG(a.actual_low_minor) OVER (ORDER BY f.week) AS wow_delta FROM forecast f LEFT JOIN actuals a ON f.week = a.week ORDER BY f.week";
                let r = compose_views(&[forecast(generated), actuals(generated)], sql, ComposeLimits::default()).unwrap();
                assert_eq!((r.snapshot_seq, r.derived_sql, r.plan_sha256.len(), r.row_count), (generated, true, 64, 2));
                assert_eq!(r.rows.get(1).and_then(|m| m.get("wow_delta")), Some(&json!(500)));
                let key = |name| (name, None, NonAdditive);
                let orders = view("orders", 7, &[key("order_id"), key("cust_id"), ("amt", Some("USD"), Additive)], &[&[1, 10, 100]]);
                let payments = view("payments", 7, &[key("pay_id"), key("cust_id")], &[&[1, 10]]);
                for (views, sql, code) in [
                    (vec![forecast(generated), actuals(generated.saturating_add(1))], "SELECT week FROM forecast", COMPOSE_SNAPSHOT_SKEW),
                    (vec![forecast(generated), actuals(generated)], "SELECT f.egp_minor + a.usd_minor AS bad FROM forecast f JOIN actuals a ON f.week = a.week", COMPOSE_SEMANTIC_UNIT_MISMATCH),
                    (vec![forecast(generated)], "SELECT SUM(ending_cash_balance) AS total_cash FROM forecast", COMPOSE_SEMANTIC_NON_ADDITIVE_SUM),
                    (vec![orders, payments], "SELECT o.cust_id, SUM(o.amt) AS s FROM orders o JOIN payments p ON o.cust_id = p.cust_id GROUP BY o.cust_id", COMPOSE_SEMANTIC_FAN_OUT_JOIN),
                    (vec![forecast(generated)], "DROP TABLE forecast", COMPOSE_SQL_NOT_READ_ONLY),
                ] {
                    assert_eq!(compose_views(&views, sql, ComposeLimits::default()).unwrap_err().code, code, "{sql}");
                }
            
        });
    }
}
