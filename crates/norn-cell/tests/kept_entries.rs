use super::{
    Entry, LOG, NewEntry, Part, Receipt, SqlEngine, append, corrupt, entry_at, part, sight_at,
    to_i64,
};
use crate::action_sight::Sight;
use crate::codec::hash_json;
use crate::error::CellError;
use crate::export::ExportRecord;
use crate::read::{LedgerEntry, entry_hash_with_pin};
use norn_ir::RuntimeValue;

pub(crate) struct Kept {
    pub(crate) export: String,
    pub(crate) journal: String,
    pub(crate) receipt: Receipt,
    pub(crate) entries: Vec<LedgerEntry>,
    pub(crate) sight: Sight,
}

fn taken_out(engine: &impl SqlEngine, commit_seq: u64) -> Result<(Entry, Sight), CellError> {
    let missing = || corrupt(commit_seq, "no such commit");
    let entry = entry_at(engine, commit_seq)?.ok_or_else(missing)?;
    let sight = sight_at(engine, commit_seq)?.ok_or_else(missing)?;
    engine.execute(
        &format!(r#"DELETE FROM "{LOG}" WHERE "commit_seq" = ?1"#),
        &[to_i64(commit_seq, "commit_seq")?.into()],
    )?;
    Ok((entry, sight))
}

pub(crate) fn replace(
    engine: &impl SqlEngine,
    commit_seq: u64,
    change: impl FnOnce(&mut Kept),
) -> Result<(), CellError> {
    let (entry, sight) = taken_out(engine, commit_seq)?;
    let mut kept = Kept {
        export: entry.head.export.clone(),
        journal: entry.journal().to_owned(),
        entries: entry.ledger_entries()?,
        receipt: entry.receipt,
        sight,
    };
    change(&mut kept);
    append(
        engine,
        NewEntry {
            export_hash: &kept.export,
            journal: kept.journal,
            receipt: &kept.receipt,
            charge: entry.head.charge,
            entries: &kept.entries,
            sight: &kept.sight,
        },
        None,
    )
}

pub(crate) fn with_format(
    engine: &impl SqlEngine,
    commit_seq: u64,
    format: u8,
) -> Result<(), CellError> {
    let missing = || corrupt(commit_seq, "no such commit");
    let head = super::head_at(engine, commit_seq)?.ok_or_else(missing)?;
    let mut bytes = head.fields().ok_or_else(missing)?;
    *bytes.first_mut().ok_or_else(missing)? = format;
    let check = super::Head::check(commit_seq, &bytes);
    bytes.extend(check);
    engine.execute(
        &format!(r#"UPDATE "{LOG}" SET "head" = ?1 WHERE "commit_seq" = ?2"#),
        &[
            crate::engine::SqlValue::Blob(bytes),
            to_i64(commit_seq, "commit_seq")?.into(),
        ],
    )?;
    Ok(())
}

pub(crate) fn replace_record(
    engine: &impl SqlEngine,
    record: &ExportRecord,
) -> Result<(), CellError> {
    let (entry, sight) = taken_out(engine, record.receipt.body.commit_seq)?;
    let hash = record.hash()?;
    let kept = (hash.as_str(), entry.head.charge, &sight);
    crate::export_journal::keep_record(engine, None, record, kept)
}

pub(crate) fn sealed(receipt: &mut Receipt, entries: &mut [LedgerEntry]) -> Result<(), CellError> {
    let body = &mut receipt.body;
    let mut previous = entries.first().map(|entry| entry.prev_hash.clone());
    for entry in entries {
        entry.world.clone_from(&body.world);
        entry.fork_pin.clone_from(&body.fork_pin);
        if let Some(previous) = &previous {
            entry.prev_hash.clone_from(previous);
        }
        entry.hash = entry_hash_with_pin(
            entry.seq,
            entry.commit_seq,
            &entry.world,
            &entry.event,
            &entry.prev_hash,
            entry.fork_pin.as_ref(),
        )?;
        previous = Some(entry.hash.clone());
        body.ledger_head.clone_from(&entry.hash);
    }
    receipt.hash = hash_json(body)?;
    Ok(())
}

pub(crate) fn texts(engine: &impl SqlEngine) -> Result<[Vec<String>; 3], CellError> {
    let (mut journals, mut receipts, mut events) = (Vec::new(), Vec::new(), Vec::new());
    for commit_seq in 1..=super::newest_commit(engine)? {
        let entry =
            entry_at(engine, commit_seq)?.ok_or_else(|| corrupt(commit_seq, "no such commit"))?;
        journals.push(entry.journal().to_owned());
        receipts.push(crate::codec::canonical_json(&entry.receipt.body)?);
        let written: Vec<RuntimeValue> = serde_json::from_str(part(&entry.text, Part::Events))?;
        for event in written {
            events.push(crate::codec::canonical_json(&event)?);
        }
    }
    Ok([journals, receipts, events])
}
