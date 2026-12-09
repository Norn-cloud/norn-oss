//! MANIFEST-LAWS-1 / LAW-04: batched per-row residue settlement for the `DuckDB` engine.

use std::collections::{BTreeMap, BTreeSet};

use duckdb::types::Value as Sql;
use duckdb::{Connection, params_from_iter};

use super::engine::{
    Outcome, dataset_table, db, finding_columns, held_values, quarantine_table, refusal,
    residue_table,
};
use super::{SettleRequest, TableSchema};

/// MANIFEST-LAWS-1 / LAW-04: record the per-row findings of the residue
/// rows up to `through` and remove those rows from the residue. A finding
/// must name a rule the engine left to that row, once, and match the
/// metadata the landing pinned for that rule.
pub(super) fn settle_rows(
    conn: &Connection,
    table: &TableSchema,
    request: &SettleRequest,
) -> Outcome<()> {
    let residue = residue_table(&table.name);
    if !request.findings.is_empty() {
        let mut statement = db(conn.prepare(&format!(
            "SELECT \":row\", \":rule\", count(*) FROM {residue} WHERE \":row\" <= ? GROUP BY \":row\", \":rule\""
        )))?;
        let residue_counts: BTreeMap<(u64, String), u64> = db(db(statement
            .query_map(params_from_iter([Sql::UBigInt(request.through)]), |row| {
                Ok(((row.get(0)?, row.get(1)?), row.get(2)?))
            }))?
        .collect::<Result<_, _>>())?;
        let checks: BTreeMap<_, _> = request
            .land
            .checks
            .iter()
            .map(|check| (check.rule.as_str(), check))
            .collect();
        let mut seen = BTreeSet::new();
        let mut validated = Vec::with_capacity(request.findings.len());
        for finding in &request.findings {
            let Some(check) = checks
                .get(finding.rule.as_str())
                .filter(|check| check.label == finding.label && check.holds() == finding.holds)
            else {
                return Err(refusal(
                    "bulk.invalid_finding",
                    "the finding does not match the landed rule's label and hold",
                ));
            };
            let key = (finding.row, finding.rule.clone());
            if residue_counts.get(&key).copied().unwrap_or(0) != 1 || !seen.insert(key) {
                return Err(refusal(
                    "bulk.invalid_finding",
                    format!(
                        "row {} is not residue of that rule up to {}",
                        finding.row, request.through
                    ),
                ));
            }
            validated.push((finding.row, *check));
        }
        let quarantine = quarantine_table(&table.name);
        let dataset = dataset_table(&table.name);
        let columns = finding_columns(table);
        let held = held_values(table);
        let sep = if held.is_empty() { "" } else { ", " };
        db(conn.execute_batch(
            "CREATE OR REPLACE TABLE \":settle_stage\" \
             (\":ord\" UBIGINT, \":row\" UBIGINT, \":reason\" VARCHAR, \":rule\" VARCHAR, \":holds\" BOOLEAN)",
        ))?;
        let inserted: Outcome<()> = (|| {
            {
                let mut appender = db(conn.appender(":settle_stage"))?;
                for (ord, (finding_row, check)) in validated.iter().enumerate() {
                    db(appender.append_row(duckdb::appender_params_from_iter([
                        Sql::UBigInt(u64::try_from(ord).unwrap_or(u64::MAX)),
                        Sql::UBigInt(*finding_row),
                        Sql::Text(check.label.clone()),
                        Sql::Text(check.rule.clone()),
                        Sql::Boolean(check.holds()),
                    ])))?;
                }
                db(appender.flush())?;
            }
            db(conn.execute(
                &format!(
                    "INSERT INTO {quarantine} ({columns}) \
                     SELECT s.\":row\", ?, s.\":reason\", s.\":rule\", s.\":holds\"{sep}{} \
                     FROM \":settle_stage\" AS s JOIN {dataset} AS d ON d.\":row\" = s.\":row\" \
                     ORDER BY s.\":ord\"",
                    held.join(", ")
                ),
                params_from_iter([Sql::Text(request.land.load.load.clone())]),
            ))?;
            Ok(())
        })();
        if inserted.is_ok() {
            db(conn.execute_batch("DROP TABLE \":settle_stage\""))?;
        } else {
            let _dropped = conn.execute_batch("DROP TABLE IF EXISTS \":settle_stage\"");
        }
        inserted?;
    }
    db(conn.execute(
        &format!("DELETE FROM {residue} WHERE \":row\" <= ?"),
        params_from_iter([Sql::UBigInt(request.through)]),
    ))?;
    Ok(())
}
