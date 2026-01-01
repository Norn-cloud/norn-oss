//! Batched record reads for collection grids: chunking, the JSON key
//! binding, and the per-fetch evidence budget.

use super::objects::ObjectRecord;
use crate::error::CellError;

/// Grid metadata queries use one JSON binding per batch to stay below the
/// portable SQL parameter limit.
pub(crate) const RECORD_READ_BATCH: usize = 256;

/// Most bytes one batch read binds as its JSON key list; a longer binding is
/// split so every collection a point read can answer stays readable.
pub(crate) const RECORD_READ_BINDING_BYTES: usize = 512 * 1024;

/// Most bytes one batch statement returns: every row it returns (fact rows and
/// prefetched receipt rows, or marking slot rows) is charged
/// [`EVIDENCE_ROW_BYTES`] plus the `octet_length` of every column it returns,
/// integer columns included, as the tables are not STRICT. It is a per-fetch
/// limit. The statement sizes each record in the same snapshot it reads, and
/// returns rows only for the longest prefix whose running total fits, none for
/// the rest; the rest of the chunk is read by a
/// later statement, and a first record that alone exceeds the limit takes the
/// authenticated point read, under that read's own limits. Results decoded
/// from earlier fetches (for markings, the decoded maps a page returns) still
/// accumulate across fetches. 256 typical grid rows (a few KiB each) read in
/// one statement.
pub(crate) const RECORD_READ_EVIDENCE_BYTES: usize = 4 * 1024 * 1024;

/// Bytes charged for each returned row's framing, on top of the
/// `octet_length` of each of its columns.
pub(crate) const EVIDENCE_ROW_BYTES: usize = 64;

/// [`RECORD_READ_EVIDENCE_BYTES`]; a test may lower it to force splits.
pub(crate) fn evidence_budget() -> usize {
    #[cfg(test)]
    if let Some(bytes) = crate::test_door::batch_budgets().evidence_bytes {
        return bytes;
    }
    RECORD_READ_EVIDENCE_BYTES
}

/// [`evidence_budget`] as a SQL binding.
pub(crate) fn evidence_budget_binding() -> i64 {
    i64::try_from(evidence_budget()).unwrap_or(i64::MAX)
}

/// `batch` over `records` in input order, at most [`RECORD_READ_BATCH`] at a
/// time. `batch` answers a prefix of its chunk: `None` declines the chunk (its
/// binding is too large) and halves it; a shorter answer leaves the rest of the
/// chunk, whose evidence did not fit the budget, to the next statement; an
/// empty one sends the first record to `point`.
pub(crate) fn read_batched<'r, T>(
    records: &[&'r ObjectRecord],
    batch: &mut impl FnMut(&[&'r ObjectRecord]) -> Result<Option<Vec<T>>, CellError>,
    point: &mut impl FnMut(&'r ObjectRecord) -> Result<T, CellError>,
) -> Result<Vec<T>, CellError> {
    fn split<'r, T>(
        mut chunk: &[&'r ObjectRecord],
        batch: &mut impl FnMut(&[&'r ObjectRecord]) -> Result<Option<Vec<T>>, CellError>,
        point: &mut impl FnMut(&'r ObjectRecord) -> Result<T, CellError>,
        out: &mut Vec<T>,
    ) -> Result<(), CellError> {
        while let Some((first, rest)) = chunk.split_first() {
            let Some(done) = batch(chunk)? else {
                #[cfg(test)]
                crate::test_door::note_declined_chunk();
                if rest.is_empty() {
                    out.push(point(first)?);
                    return Ok(());
                }
                let (left, right) = chunk.split_at(chunk.len() / 2);
                split(left, batch, point, out)?;
                chunk = right;
                continue;
            };
            let answered = done.len();
            let unanswered = chunk
                .get(answered..)
                .ok_or(CellError::OutOfRange("batch answers"))?;
            out.extend(done);
            chunk = if answered == 0 {
                #[cfg(test)]
                crate::test_door::note_budget_point_read();
                out.push(point(first)?);
                rest
            } else {
                #[cfg(test)]
                if !unanswered.is_empty() {
                    crate::test_door::note_deferred_records(unanswered.len());
                }
                unanswered
            };
        }
        Ok(())
    }
    let mut out = Vec::with_capacity(records.len());
    for chunk in records.chunks(RECORD_READ_BATCH) {
        split(chunk, batch, point, &mut out)?;
    }
    Ok(out)
}

/// A batch statement's rows grouped by record position, in order. The
/// positions must be exactly `0..k` for some `k <= chunk`, the answered
/// prefix; anything else fails closed.
pub(crate) fn answered_prefix<R>(
    grouped: std::collections::BTreeMap<u64, R>,
    chunk: usize,
) -> Result<Vec<R>, CellError> {
    let mut answered = Vec::with_capacity(grouped.len());
    for (expected, (position, rows)) in (0_u64..).zip(grouped) {
        if position != expected || answered.len() >= chunk {
            return Err(CellError::OutOfRange("batch record position"));
        }
        answered.push(rows);
    }
    Ok(answered)
}

/// The JSON binding of `keys`, or `None` past [`RECORD_READ_BINDING_BYTES`].
pub(crate) fn batch_binding(keys: &impl serde::Serialize) -> Result<Option<String>, CellError> {
    let binding = serde_json::to_string(keys)?;
    Ok((binding.len() <= RECORD_READ_BINDING_BYTES).then_some(binding))
}
