use std::collections::{BTreeMap, BTreeSet};

use norn_cell::engine::SqlEngine;
use norn_cell::{HostStore, MAIN_WORLD, SealBinding, SealPurpose, ShownSeal};
use norn_ir::canonical::canonical_json_exact_of;
use norn_kernel::{SeenRecord, SeenRecords};
use zeroize::Zeroizing;

use crate::host::DevHost;
use crate::object_routes::{
    ObservedRow, RowIdentity, RowValues, RowVisibilityCache, grid_visibility_cached,
    rows_with_sources,
};
use crate::objects::NornQueriedRecord;
use crate::policy::PolicyObjectAccess;
use crate::privacy::cell_disclosure::disclosed_batch;
use crate::privacy::disclosure::project_listed_row;
use crate::privacy::row_visibility::disclose_matching_rows;
use crate::refusal::Refusal;

const DIGEST_BYTES: usize = 4;
const VERSION_BYTES: usize = 8;
const DIGEST_KEY_DOMAIN: &[u8] = b"norn.seen.digest-key/1\0";

pub(crate) struct SeenMarks {
    seal: ShownSeal,
    digest_key: Zeroizing<[u8; 32]>,
    world: String,
    definitions_version: u64,
}

type Digests = Vec<[u8; DIGEST_BYTES]>;

impl SeenMarks {
    pub(crate) fn new<E: SqlEngine>(
        host: &DevHost<E>,
        secret: &[u8; 32],
        definitions_version: u64,
    ) -> Result<Self, Refusal> {
        let digest_key = crate::uploads::hmac(secret, DIGEST_KEY_DOMAIN);
        Ok(Self {
            seal: ShownSeal::new(secret, SealPurpose::RecordShown).map_err(Refusal::host)?,
            digest_key: Zeroizing::new(digest_key),
            world: format!("{}\0{MAIN_WORLD}", host.scope().key()),
            definitions_version,
        })
    }

    fn binding<'a>(&'a self, reader: &'a str, shown: &'a NornQueriedRecord) -> SealBinding<'a> {
        SealBinding {
            object_type: &shown.object_type,
            object_id: &shown.id,
            scope: &self.world,
            reader,
            definitions_version: self.definitions_version,
        }
    }

    fn digests(
        &self,
        properties: &[String],
        shown: &NornQueriedRecord,
    ) -> Result<Digests, Refusal> {
        properties
            .iter()
            .map(|property| {
                let value = shown
                    .values
                    .as_ref()
                    .and_then(|values| values.get(property));
                let withheld = shown.withheld_properties.contains(property);
                let mask = shown.masked.get(property).map(|masked| masked.mode);
                let message =
                    canonical_json_exact_of(&(property, value.is_some(), value, withheld, mask))
                        .map_err(Refusal::host)?;
                let mut digest = [0_u8; DIGEST_BYTES];
                let keyed = crate::uploads::hmac(self.digest_key.as_slice(), &message);
                for (kept, byte) in digest.iter_mut().zip(keyed) {
                    *kept = byte;
                }
                Ok(digest)
            })
            .collect()
    }

    fn mark(
        &self,
        reader: &str,
        properties: &[String],
        shown: &NornQueriedRecord,
    ) -> Result<Option<String>, Refusal> {
        let Some(version) = shown.version.filter(|_| !shown.withheld) else {
            return Ok(None);
        };
        let mut content = version.to_be_bytes().to_vec();
        content.extend(self.digests(properties, shown)?.into_iter().flatten());
        self.seal
            .seal(&self.binding(reader, shown), &content, |nonce| {
                crate::actions::v2::entropy(nonce)
            })
            .map(Some)
            .map_err(Refusal::host)
    }

    fn compare(
        &self,
        reader: &str,
        properties: &[String],
        shown: &NornQueriedRecord,
        mark: &str,
    ) -> Result<SeenRecord, Refusal> {
        let now = self.digests(properties, shown)?;
        let content = self.seal.open(&self.binding(reader, shown), mark);
        let Some(then) = content
            .as_ref()
            .and_then(|content| digests_in(content, now.len()))
        else {
            return Ok(SeenRecord::Unusable);
        };
        let changed = properties
            .iter()
            .zip(then.iter().zip(&now))
            .filter(|(_, (then, now))| then != now)
            .map(|(property, _)| property.clone())
            .collect();
        Ok(SeenRecord::Compared(changed))
    }
}

fn digests_in(content: &[u8], fields: usize) -> Option<Digests> {
    let (_version, digests) = content.split_first_chunk::<VERSION_BYTES>()?;
    let (digests, rest) = digests.as_chunks::<DIGEST_BYTES>();
    (rest.is_empty() && digests.len() == fields).then(|| digests.to_vec())
}

fn properties<E: SqlEngine>(
    store: &HostStore<E>,
    object_type: &str,
) -> Result<Vec<String>, Refusal> {
    let mut names: Vec<String> = store
        .model()
        .effective_property_types(object_type)
        .map_err(Refusal::host)?
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    names.sort_unstable();
    names.dedup();
    Ok(names)
}

fn shown<E: SqlEngine>(
    host: &DevHost<E>,
    store: &HostStore<E>,
    reader: &str,
    (object_type, id): (&str, &str),
) -> Result<Option<NornQueriedRecord>, Refusal> {
    let read = store.read();
    let row = read
        .object(MAIN_WORLD, object_type, id)
        .map_err(Refusal::host)?;
    let rows = rows_with_sources(&read, Ok(row.into_iter().collect()))?;
    let mut visibility = RowVisibilityCache::new(host, &PolicyObjectAccess, reader);
    let seen = grid_visibility_cached(&mut visibility, rows);
    let catalog = host.marking_catalog(&read)?;
    let records = seen.iter().map(|(_, row)| row).collect::<Vec<_>>();
    let evidence = disclosed_batch(host, store, reader, &catalog, None, &records)?;
    let pending = seen
        .into_iter()
        .map(|(values, row)| {
            let identity = RowIdentity {
                object_type: row.object_type,
                id: row.id,
                scope: row.scope,
            };
            let payload = RowValues {
                version: row.version,
                values: row.values,
            };
            (values, identity, payload)
        })
        .collect();
    let mut rows: Vec<ObservedRow> = disclose_matching_rows(pending, evidence)
        .ok_or_else(|| Refusal::host("the record and its markings differ"))?;
    Ok(rows
        .pop()
        .and_then(|row| project_listed_row(host, reader, &catalog, row))
        .map(|listed| listed.to_queried().as_inner().clone())
        .filter(|record| !record.withheld))
}

pub(crate) struct GivenMark {
    pub(crate) binding: String,
    pub(crate) record: Option<(String, String)>,
    pub(crate) mark: String,
}

pub(crate) fn compared<E: SqlEngine>(
    host: &DevHost<E>,
    store: &HostStore<E>,
    marks: &SeenMarks,
    reader: &str,
    given: Vec<GivenMark>,
) -> Result<SeenRecords, Refusal> {
    let mut records = BTreeMap::new();
    for GivenMark {
        binding,
        record,
        mark,
    } in given
    {
        let seen = match record {
            None => SeenRecord::Unusable,
            Some((object_type, id)) => match shown(host, store, reader, (&object_type, &id))? {
                None => SeenRecord::Gone,
                Some(now) => {
                    let properties = properties(store, &now.object_type)?;
                    marks.compare(reader, &properties, &now, &mark)?
                }
            },
        };
        records.insert(binding, seen);
    }
    Ok(SeenRecords::Given(records))
}

pub(crate) fn marks<E: SqlEngine>(
    host: &DevHost<E>,
    reader: &str,
    records: &[&NornQueriedRecord],
) -> Result<Vec<Option<String>>, Refusal> {
    let unmarked = vec![None; records.len()];
    let secret = host
        .hosted_v2
        .lock()
        .map_err(Refusal::host)?
        .seen_secret()
        .map_err(Refusal::host)?;
    let Some(secret) = secret else {
        return Ok(unmarked);
    };
    let mut declared = BTreeMap::new();
    let version = {
        let cell = host.cell()?;
        let store = cell.owner();
        for record in records {
            if !declared.contains_key(&record.object_type) {
                let names = properties(store, &record.object_type)?;
                declared.insert(record.object_type.clone(), names);
            }
        }
        store
            .read()
            .active_definitions_version()
            .map_err(Refusal::host)?
    };
    let Some(version) = version else {
        return Ok(unmarked);
    };
    let marks = SeenMarks::new(host, &secret, version)?;
    records
        .iter()
        .map(|record| {
            declared
                .get(&record.object_type)
                .map_or(Ok(None), |names| marks.mark(reader, names, record))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use hegel::generators as gs;

    use super::{Digests, digests_in};

    #[hegel::test(crate::hegel_cases(256))]
    fn a_mark_reads_back_only_for_its_own_number_of_fields(tc: hegel::TestCase) {
        let digests: Digests = tc
            .draw(gs::vecs(gs::integers::<u32>()).max_size(48))
            .into_iter()
            .map(u32::to_be_bytes)
            .collect();
        let version = tc.draw(gs::integers::<u64>());
        let asked = tc.draw(gs::integers::<usize>().max_value(48));
        let mut content = version.to_be_bytes().to_vec();
        content.extend(digests.iter().flatten());
        assert_eq!(
            digests_in(&content, asked),
            (asked == digests.len()).then(|| digests.clone())
        );
        content.push(0);
        assert_eq!(digests_in(&content, digests.len()), None);
    }
}
