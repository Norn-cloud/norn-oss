use serde_json::{Value, json};

use super::{Result, SOURCE, check, fixture_envelopes, refuses};

fn currency_source(currency: &str, view: &str, objective: Option<(&str, &str)>) -> String {
    let goal = objective.map_or_else(String::new, |(column, unit)| {
        format!(
            r#"
export const spend = Norn.objective(book, {{
  id: "spend",
  name: "Track bill spend",
  goal: reliableBooks,
  priorityTier: "operational_target",
  view: ledger,
  column: "{column}",
  unitCode: "{unit}",
  direction: "minimize",
}})"#
        )
    });
    format!(
        r#"{SOURCE}
export const Bill = Norn.object(book, {{
  name: "Bill",
  implements: ["core.Process"],
  properties: {{
    currency: {currency},
    amount: T.decimal({{scale:2,lo:"0.00",hi:"10.00",currencySource:{{property:"currency"}},additivity:{{kind:"additive"}}}}),
  }},
}})
export const ledger = Norn.view(book, {{ id: "ledger", from: Bill, {view} }}){goal}
"#
    )
}

fn spend_mut(artifacts: &mut [Value]) -> Result<&mut Value> {
    artifacts
        .iter_mut()
        .filter_map(|a| a.pointer_mut("/payload/extensions/norn.v2~11.0.0/intents"))
        .filter_map(Value::as_array_mut)
        .flatten()
        .find(|item| item["id"] == "book.spend")
        .ok_or_else(|| "missing book.spend objective".into())
}

#[test]
fn currency_objectives_require_a_single_matching_currency_code() -> Result<()> {
    let aggregates =
        r#"select: { total: Agg.sum("amount"), lowest: Agg.min("amount"), rows: Agg.count() }"#;
    let filtered = format!(r#"where: b => b.currency === "USD", {aggregates}"#);
    for (currency, view) in [
        (r#"T.enum(["USD"])"#, aggregates),
        ("T.currency()", filtered.as_str()),
    ] {
        for column in ["total", "lowest"] {
            let valid = currency_source(currency, view, Some((column, "USD")));
            let report = check(&valid, true)?;
            assert!(
                report["obligations"]["intent"]["objects"]
                    .as_array()
                    .is_some_and(|objects| objects
                        .iter()
                        .any(|entry| entry["objectType"] == "book.Voucher"
                            && entry["status"] == "exhaustive-finite"))
            );
            let mismatched = currency_source(currency, view, Some((column, "EUR")));
            assert!(fixture_envelopes("mismatch.ts", &mismatched).is_err());
            assert!(
                report["obligations"]["intent"]["records"]
                    .as_array()
                    .is_some_and(|records| records.iter().any(|row| {
                        row["values"]["id"] == "book.spend"
                            && row["values"]["metric_expr"] == format!("book.ledger.{column}")
                            && row["values"]["unit_code"] == "USD"
                            && row["status"] == "unmeasured"
                    }))
            );
            let base: Vec<Value> = serde_json::from_str(&fixture_envelopes("bill.ts", &valid)?)?;
            for wrong in ["EUR", "usd", "bills"] {
                let mut forged = base.clone();
                spend_mut(&mut forged)?["unitCode"] = json!(wrong);
                refuses(&forged, "law.model.unknown_binding")?;
            }
        }
        check(
            &currency_source(currency, view, Some(("rows", "bills"))),
            true,
        )?;
    }

    let malformed = currency_source(
        r#"T.enum(["USD", "bad"])"#,
        &filtered,
        Some(("total", "USD")),
    );
    assert!(fixture_envelopes("bad.ts", &malformed).is_err());

    let grouped = r#"groupBy: ["currency"], select: { code: b => b.currency, total: Agg.sum("amount"), lowest: Agg.min("amount"), rows: Agg.count() }"#;
    check(&currency_source("T.currency()", grouped, None), true)?;
    let grouped_count = currency_source("T.currency()", grouped, Some(("rows", "bills")));
    check(&grouped_count, true)?;
    let base: Vec<Value> = serde_json::from_str(&fixture_envelopes("grouped.ts", &grouped_count)?)?;
    for column in ["total", "lowest"] {
        let ambiguous = currency_source("T.currency()", grouped, Some((column, "USD")));
        assert!(fixture_envelopes("ambiguous.ts", &ambiguous).is_err());
        for unit in ["USD", "EUR", "bills"] {
            let mut forged = base.clone();
            let objective = spend_mut(&mut forged)?;
            objective["column"] = json!(column);
            objective["unitCode"] = json!(unit);
            refuses(&forged, "law.model.unknown_binding")?;
        }
    }
    Ok(())
}
