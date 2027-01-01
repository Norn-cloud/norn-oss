use super::objects::ObjectRecord;
use crate::error::CellError;

pub(crate) const RECORD_READ_BATCH: usize = 256;

pub(crate) const RECORD_READ_BINDING_BYTES: usize = 512 * 1024;

pub(crate) const RECORD_READ_EVIDENCE_BYTES: usize = 4 * 1024 * 1024;

pub(crate) const EVIDENCE_ROW_BYTES: usize = 64;

pub(crate) fn evidence_budget() -> usize {
    #[cfg(test)]
    if let Some(bytes) = crate::test_door::batch_budgets().evidence_bytes {
        return bytes;
    }
    RECORD_READ_EVIDENCE_BYTES
}

pub(crate) fn evidence_budget_binding() -> i64 {
    i64::try_from(evidence_budget()).unwrap_or(i64::MAX)
}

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

pub(crate) fn batch_binding(keys: &impl serde::Serialize) -> Result<String, CellError> {
    Ok(serde_json::to_string(keys)?)
}

pub(crate) fn bounded_binding(keys: &impl serde::Serialize) -> Result<Option<String>, CellError> {
    let binding = batch_binding(keys)?;
    Ok((binding.len() <= RECORD_READ_BINDING_BYTES).then_some(binding))
}
