#![doc = " Predicate reads over the normalized store (split from `host`): the"]

use norn_kernel::cell_host::JsonObject;
use norn_kernel::{FactKey, FactVersion, PredicateObject, PredicateQuery};

use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::reactive::{DecodeBudget, ReactiveLimits};
use crate::read::HostReader;
use crate::store::MAIN_WORLD;

pub(crate) fn slice_bytes() -> u64 {
    norn_ir::ResourceLimitProfile::norn_limits_v1()
        .slice
        .max_canonical_bytes
}

pub(crate) fn predicate_objects<S: SqlEngine>(
    reader: &HostReader<'_, S>,
    predicate: &PredicateQuery,
    limit: usize,
    max_bytes: u64,
) -> Result<Option<Vec<PredicateObject>>, CellError> {
    reader.check_live()?;
    let scan_cap = usize::try_from(
        norn_ir::ResourceLimitProfile::norn_limits_v1()
            .slice
            .max_records,
    )
    .unwrap_or(usize::MAX);
    if !reader
        .model()
        .object_types()
        .any(|defined| defined.name == predicate.object_type)
    {
        return Ok(None);
    }
    let mut limits = ReactiveLimits::from_profile(&norn_ir::ResourceLimitProfile::norn_limits_v1());
    limits.max_candidate_bytes_per_commit = max_bytes;
    let mut budget = DecodeBudget::new(&limits);
    let Some(records) = reader.list_after_with_budget(
        MAIN_WORLD,
        predicate.object_type.as_str(),
        scan_cap.saturating_add(1),
        &mut budget,
    )?
    else {
        return Ok(None);
    };
    if records.len() > scan_cap {
        return Ok(None);
    }
    let candidates: Vec<(FactKey, FactVersion, JsonObject)> = records
        .into_iter()
        .map(|record| {
            (
                FactKey::new(record.object_type, record.id),
                FactVersion(record.version),
                record.values,
            )
        })
        .collect();
    Ok(Some(norn_kernel::predicate_read::select_members(
        predicate,
        candidates
            .iter()
            .map(|(key, version, values)| (key, *version, values)),
        limit,
    )))
}
