//! Cell clock projection verification and quantity reservation expiry timers.

use norn_kernel::quantity::QuantityError;

use crate::codec::hash_json;
use crate::engine::SqlEngine;
use crate::read::to_u64;
use crate::{CellError, ReceiptBody};

pub(crate) const EXPIRY_TIMER_PREFIX: &str = "norn.quantity.expiry/";

pub(crate) fn expiry_timer_id(
    world: &str,
    ledger: &str,
    reservation: &str,
) -> Result<String, CellError> {
    Ok(format!(
        "{EXPIRY_TIMER_PREFIX}{}",
        hash_json(&(world, ledger, reservation))?
    ))
}

pub(crate) fn expiry_timer(
    world: &str,
    ledger: &str,
    reservation: &str,
    due: u64,
) -> Result<norn_ir::RuntimeValue, CellError> {
    norn_ir::runtime::encode(&serde_json::json!({
        "world": world,
        "ledger": ledger,
        "reservation": reservation,
        "due": due,
    }))
    .map_err(CellError::Encoding)
}

/// Verify and read the cell-wide clock projection against the latest receipt.
///
/// # Errors
/// Projection loss, mismatch or storage errors.
pub(crate) fn clock_floor<S: SqlEngine>(engine: &S) -> Result<u64, CellError> {
    let floor = engine.query_optional(
        r#"SELECT c.logical_time,c.commit_seq,c.receipt_hash,r.world,r.commit_seq,r.receipt_hash,r.receipt
        FROM "_norn_clock" AS c LEFT JOIN "_norn_receipt" AS r
          ON r.commit_seq=(SELECT MAX(commit_seq) FROM "_norn_receipt") WHERE c.id=1"#,
        &[],
        |row| {
            let projected = (
                to_u64(row.get(0)?, "cell clock")?,
                to_u64(row.get(1)?, "clock commit")?,
                row.get::<String>(2)?,
            );
            let Some(record) = row.get::<Option<String>>(6)? else {
                if projected != (0, 0, String::new()) {
                    return Err(QuantityError::Corrupt.into());
                }
                return Ok(0);
            };
            let body: ReceiptBody = serde_json::from_str(&record)?;
            let world: String = row.get(3)?;
            let seq = to_u64(row.get(4)?, "clock receipt")?;
            let hash: String = row.get(5)?;
            if body.world != world
                || body.commit_seq != seq
                || hash_json(&body)? != hash
                || projected != (body.logical_time, seq, hash)
            {
                return Err(QuantityError::Corrupt.into());
            }
            Ok(projected.0)
        },
    )?;
    floor.ok_or_else(|| QuantityError::Corrupt.into())
}
