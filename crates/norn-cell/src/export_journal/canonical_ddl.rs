//! Compose the canonical record with a pre-encoded DDL string.

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::codec::canonical_json;
use crate::error::CellError;
#[cfg(debug_assertions)]
use crate::export::ExportRecord;

use super::ExportRecordRef;

/// Borrow the top-level string token so a nested ddlSql field cannot take its place.
#[derive(Deserialize)]
struct DdlField<'a> {
    #[serde(borrow, rename = "ddlSql")]
    ddl: &'a RawValue,
}

pub(super) fn for_export(
    record: &mut ExportRecordRef<'_>,
    quoted_ddl: &str,
) -> Result<String, CellError> {
    let ddl = std::mem::take(&mut record.ddl_sql);
    let canonical = with_empty_ddl(record, quoted_ddl);
    record.ddl_sql = ddl;
    canonical
}

#[cfg(debug_assertions)]
pub(crate) fn for_rebuilt(
    record: &mut ExportRecord,
    expected_ddl: &str,
    quoted_ddl: &str,
) -> Result<String, CellError> {
    if record.ddl_sql != expected_ddl {
        return canonical_json(record);
    }
    record.ddl_sql.clear();
    with_empty_ddl(record, quoted_ddl)
}

fn with_empty_ddl(record: &impl Serialize, quoted_ddl: &str) -> Result<String, CellError> {
    let mut canonical = canonical_json(record)?;
    let DdlField { ddl } = serde_json::from_str(&canonical)?;
    let token = ddl.get();
    let invalid = || CellError::Encoding("canonical DDL field is outside its record".to_owned());
    let start = token
        .as_ptr()
        .addr()
        .checked_sub(canonical.as_ptr().addr())
        .ok_or_else(invalid)?;
    let end = start.checked_add(token.len()).ok_or_else(invalid)?;
    if canonical.get(start..end) != Some(token) {
        return Err(invalid());
    }
    canonical.replace_range(start..end, quoted_ddl);
    Ok(canonical)
}
