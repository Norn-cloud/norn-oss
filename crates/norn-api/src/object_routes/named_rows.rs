use std::collections::BTreeMap;

use norn_cell::{MAIN_WORLD, engine::SqlEngine};
use serde_json::value::{RawValue, to_raw_value};

use super::{
    ObjectAccess, RowVisibilityCache, SCAN_BATCH, collection, grid_visibility_cached,
    held_marked_disclosed, locked, rows_with_sources,
};
use crate::host::Reads;
use crate::privacy::disclosure::project_listed_row;
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

fn readable_types<'a, E: SqlEngine>(
    host: &Reads<'_, E>,
    (scope, actor): (&ScopeQuery, &str),
    keys: &'a [(String, String)],
    access: &dyn ObjectAccess,
) -> Result<BTreeMap<&'a str, bool>, Refusal> {
    let mut readable = BTreeMap::new();
    for (object_type, _) in keys {
        if !readable.contains_key(object_type.as_str()) {
            let asked = match collection(host, scope, Some(actor), object_type, access) {
                Ok(_) => true,
                Err(refusal) if matches!(refusal.status, 403 | 404) => false,
                Err(refusal) => return Err(refusal),
            };
            readable.insert(object_type.as_str(), asked);
        }
    }
    Ok(readable)
}

pub(crate) fn get_named_rows<E: SqlEngine>(
    host: &Reads<'_, E>,
    (scope, actor): (&ScopeQuery, &str),
    keys: &[(String, String)],
    access: &dyn ObjectAccess,
    most_bytes: usize,
) -> Result<Vec<Box<RawValue>>, Refusal> {
    let readable = readable_types(host, (scope, actor), keys, access)?;
    let mut start = None;
    let mut visibility_cache = RowVisibilityCache::new(host, access, actor);
    let mut answer = Vec::with_capacity(keys.len());
    let mut bytes = 0_usize;
    for batch in keys.chunks(SCAN_BATCH) {
        let (places, candidates) = locked(host, access, &mut start, |reader| {
            let mut places = Vec::with_capacity(batch.len());
            let mut found = Vec::with_capacity(batch.len());
            for (object_type, id) in batch {
                let asked = readable.get(object_type.as_str()) == Some(&true)
                    && reader.model().has_type(object_type);
                let row = if asked {
                    reader
                        .object(MAIN_WORLD, object_type, id)
                        .map_err(Refusal::host)?
                } else {
                    None
                };
                places.push(
                    row.as_ref()
                        .map(|row| (row.object_type.clone(), row.id.clone())),
                );
                found.extend(row);
            }
            Ok((places, rows_with_sources(reader, Ok(found))?))
        })?;
        let seen = grid_visibility_cached(&mut visibility_cache, candidates);
        let checked = held_marked_disclosed(host, access, actor, None, seen, &mut start)?;
        let mut listed = checked
            .rows
            .into_iter()
            .filter_map(|observed| project_listed_row(host, actor, &checked.catalog, observed))
            .map(|listed| listed.to_queried())
            .peekable();
        for place in places {
            let row = place.and_then(|(object_type, id)| {
                listed.next_if(|row| row.object_type == object_type && row.id == id)
            });
            let row = to_raw_value(&row).map_err(Refusal::host)?;
            bytes = bytes.saturating_add(row.get().len());
            if bytes > most_bytes && !answer.is_empty() {
                return Ok(answer);
            }
            answer.push(row);
        }
        if listed.next().is_some() {
            return Err(Refusal::host("a checked row has no place in its batch"));
        }
    }
    Ok(answer)
}
