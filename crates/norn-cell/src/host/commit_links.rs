//! SQLite link reads for the kernel commit guard.

use norn_kernel::{FactKey, LinkKey};

use crate::engine::SqlEngine;
use crate::error::CellError;
use crate::reactive::{DecodeBudget, ReactiveLimits};
use crate::read::StoreReader;
use crate::store::MAIN_WORLD;

pub(super) fn bounded_links_of<S: SqlEngine>(
    reader: &StoreReader<'_, S>,
    key: &FactKey,
    max_records: usize,
    max_bytes: usize,
) -> Result<Option<Vec<LinkKey>>, CellError> {
    if max_records == 0 {
        return Ok(None);
    }
    let mut limits = ReactiveLimits::from_profile(&norn_ir::ResourceLimitProfile::norn_limits_v1());
    limits.max_scan = max_records;
    limits.max_candidate_bytes_per_commit = u64::try_from(max_bytes).unwrap_or(u64::MAX);
    let mut budget = DecodeBudget::new(&limits);
    let Some(page) = reader.links_touching_page_with_budget(
        MAIN_WORLD,
        key.object_type.as_str(),
        &key.key,
        crate::read::LinkDirection::Both,
        None,
        None,
        max_records,
        &mut budget,
        u64::try_from(max_bytes).unwrap_or(u64::MAX),
    )?
    else {
        return Ok(None);
    };
    // An oversized candidate is omitted by the page reader with zero decoded
    // bytes. Such a page cannot prove an empty, complete neighborhood.
    if page.has_more_candidates || (page.candidate_count > 0 && page.candidate_bytes == 0) {
        return Ok(None);
    }
    Ok(Some(
        page.items
            .into_iter()
            .map(|record| {
                let link = record.edge;
                LinkKey::new(
                    FactKey::new(link.source_type, link.source),
                    link.link,
                    FactKey::new(link.target_type, link.target),
                )
            })
            .collect(),
    ))
}

pub(super) fn links_of<S: SqlEngine>(
    reader: &StoreReader<'_, S>,
    key: &FactKey,
) -> Result<Vec<LinkKey>, CellError> {
    let mut links: Vec<LinkKey> = reader
        .links_touching(MAIN_WORLD, key.object_type.as_str(), &key.key)?
        .into_iter()
        .map(|link| {
            LinkKey::new(
                FactKey::new(link.source_type, link.source),
                link.link,
                FactKey::new(link.target_type, link.target),
            )
        })
        .collect();
    links.sort();
    Ok(links)
}
