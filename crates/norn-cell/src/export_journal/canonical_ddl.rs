//! Compose the canonical record with a pre-encoded DDL string and
//! pre-canonicalized commit artifacts.

use std::fmt::Write as _;

use norn_ir::canonical::write_canonical_string;

use crate::codec::{append_canonical_ledger_entry, canonical_json};
use crate::error::CellError;
#[cfg(debug_assertions)]
use crate::export::ExportRecord;

use super::ExportRecordRef;

/// Already-canonicalized commit components reused when building the export
/// record so `batch`, `receipt`, and `entries[*].event` are never serialized
/// twice.
pub(crate) struct PreCanonicalExport<'a> {
    pub(crate) batch: &'a str,
    pub(crate) batch_without_events: &'a str,
    pub(crate) events: &'a [String],
    pub(crate) receipt_body: &'a str,
}

#[expect(
    clippy::let_underscore_must_use,
    reason = "fmt::Write for String is infallible; its trait signature still returns Result"
)]
fn push_u32(out: &mut String, value: u32) {
    let _ = write!(out, "{value}");
}

fn push_field_prefix(out: &mut String, first: &mut bool, key: &str) {
    if !*first {
        out.push(',');
    }
    *first = false;
    out.push('"');
    out.push_str(key);
    out.push_str("\":");
}

fn append_export_entries(
    out: &mut String,
    record: &ExportRecordRef<'_>,
    pre: Option<&PreCanonicalExport<'_>>,
) -> Result<(), CellError> {
    out.push('[');
    if let Some(pre) = pre
        && pre.events.len() == record.entries.len()
    {
        for (index, (entry, event_json)) in record.entries.iter().zip(pre.events).enumerate() {
            if index > 0 {
                out.push(',');
            }
            append_canonical_ledger_entry(out, entry, event_json)?;
        }
    } else {
        for (index, entry) in record.entries.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            out.push_str(&canonical_json(entry)?);
        }
    }
    out.push(']');
    Ok(())
}

/// Assemble the Norn1 canonical JSON of `record` directly in sorted key order,
/// splicing `quoted_ddl` and any [`PreCanonicalExport`] fragments without
/// re-parsing or re-canonicalizing the record.
pub(super) fn for_export(
    record: &ExportRecordRef<'_>,
    quoted_ddl: &str,
    pre: Option<&PreCanonicalExport<'_>>,
) -> Result<String, CellError> {
    let estimated = quoted_ddl
        .len()
        .saturating_add(pre.map_or(512, |p| {
            p.batch
                .len()
                .saturating_mul(2)
                .saturating_add(p.receipt_body.len())
        }))
        .saturating_add(512);
    let mut out = String::with_capacity(estimated);
    out.push('{');
    let mut first = true;

    if !record.automation_continuation.is_none() {
        push_field_prefix(&mut out, &mut first, "automationContinuation");
        out.push_str(&canonical_json(&record.automation_continuation)?);
    }
    if !record.automation_inline.is_none() {
        push_field_prefix(&mut out, &mut first, "automationInline");
        out.push_str(&canonical_json(&record.automation_inline)?);
    }
    push_field_prefix(&mut out, &mut first, "batch");
    if let Some(pre) = pre {
        out.push_str(pre.batch);
    } else {
        out.push_str(&canonical_json(record.batch)?);
    }
    push_field_prefix(&mut out, &mut first, "bindings");
    out.push_str(&canonical_json(record.bindings)?);
    push_field_prefix(&mut out, &mut first, "consumedInput");
    match record.consumed_input {
        Some(value) => out.push_str(&canonical_json(value)?),
        None => out.push_str("null"),
    }
    push_field_prefix(&mut out, &mut first, "ddlHash");
    write_canonical_string(record.ddl_hash, &mut out);
    push_field_prefix(&mut out, &mut first, "ddlSql");
    out.push_str(quoted_ddl);
    if let Some(install) = record.definition_install {
        push_field_prefix(&mut out, &mut first, "definitionInstall");
        out.push_str(&canonical_json(install)?);
    }
    push_field_prefix(&mut out, &mut first, "entries");
    append_export_entries(&mut out, record, pre)?;
    push_field_prefix(&mut out, &mut first, "format");
    write_canonical_string(record.format, &mut out);
    if !record.initial_model.is_none() {
        push_field_prefix(&mut out, &mut first, "initialModel");
        out.push_str(&canonical_json(&record.initial_model)?);
    }
    push_field_prefix(&mut out, &mut first, "modelHash");
    write_canonical_string(record.model_hash, &mut out);
    if !record.pending_observations.is_empty() {
        push_field_prefix(&mut out, &mut first, "pendingObservations");
        out.push_str(&canonical_json(&record.pending_observations)?);
    }
    push_field_prefix(&mut out, &mut first, "previous");
    write_canonical_string(record.previous, &mut out);
    if let Some(quantity) = record.quantity_input {
        push_field_prefix(&mut out, &mut first, "quantityInput");
        out.push_str(&canonical_json(quantity)?);
    }
    push_field_prefix(&mut out, &mut first, "receipt");
    if let Some(pre) = pre {
        out.push_str(r#"{"body":"#);
        out.push_str(pre.receipt_body);
        out.push_str(r#","hash":"#);
        write_canonical_string(&record.receipt.hash, &mut out);
        out.push('}');
    } else {
        out.push_str(&canonical_json(record.receipt)?);
    }
    if !record.source_evidence.is_empty() {
        push_field_prefix(&mut out, &mut first, "sourceEvidence");
        out.push_str(&canonical_json(&record.source_evidence)?);
    }
    if let Some(version) = record.storage_version.as_option() {
        push_field_prefix(&mut out, &mut first, "storageVersion");
        push_u32(&mut out, version);
    }
    push_field_prefix(&mut out, &mut first, "storeFormat");
    write_canonical_string(record.store_format, &mut out);
    out.push('}');

    #[cfg(debug_assertions)]
    {
        debug_assert_eq!(
            out,
            canonical_json(record)?,
            "direct ExportRecord canonical assembly differs from canonical_json"
        );
    }
    Ok(out)
}

#[cfg(debug_assertions)]
pub(crate) fn for_rebuilt(
    record: &ExportRecord,
    expected_ddl: &str,
    quoted_ddl: &str,
) -> Result<String, CellError> {
    if record.ddl_sql != expected_ddl {
        return canonical_json(record);
    }
    let view = ExportRecordRef {
        format: &record.format,
        store_format: &record.store_format,
        ddl_hash: &record.ddl_hash,
        model_hash: &record.model_hash,
        ddl_sql: &record.ddl_sql,
        bindings: &record.bindings,
        previous: &record.previous,
        batch: &record.batch,
        quantity_input: record.quantity_input.as_ref(),
        receipt: &record.receipt,
        entries: &record.entries,
        consumed_input: record.consumed_input.as_ref(),
        definition_install: record.definition_install.as_ref(),
        initial_model: crate::export::ExportInitialModelRef::from_option(
            record.initial_model.as_ref(),
        ),
        storage_version: record.storage_version,
        automation_continuation: crate::export::ExportAutomationContinuationRef::from_option(
            record.automation_continuation.as_ref(),
        ),
        automation_inline: crate::export::ExportAutomationInlineRef::from_option(
            record.automation_inline.as_ref(),
        ),
        source_evidence: &record.source_evidence,
        pending_observations: &record.pending_observations,
    };
    for_export(&view, quoted_ddl, None)
}
