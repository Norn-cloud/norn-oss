use std::collections::BTreeMap;

use norn_cell::engine::SqlEngine;
use norn_cell::{
    GivenVersion, HostStore, MAIN_WORLD, RecordSight, SealBinding, SealPurpose, ShownSeal,
};
use norn_ir::RuntimeObject;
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
    ) -> Result<(SeenRecord, Option<u64>), Refusal> {
        let now = self.digests(properties, shown)?;
        let content = self.seal.open(&self.binding(reader, shown), mark);
        let Some((version, then)) = content
            .as_ref()
            .and_then(|content| digests_in(content, now.len()))
        else {
            return Ok((SeenRecord::Unusable, None));
        };
        let changed = properties
            .iter()
            .zip(then.iter().zip(&now))
            .filter(|(_, (then, now))| then != now)
            .map(|(property, _)| property.clone())
            .collect();
        Ok((SeenRecord::Compared(changed), Some(version)))
    }
}

fn digests_in(content: &[u8], fields: usize) -> Option<(u64, Digests)> {
    let (version, digests) = content.split_first_chunk::<VERSION_BYTES>()?;
    let (digests, rest) = digests.as_chunks::<DIGEST_BYTES>();
    (rest.is_empty() && digests.len() == fields)
        .then(|| (u64::from_be_bytes(*version), digests.to_vec()))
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

pub(crate) struct Subject {
    pub(crate) binding: String,
    pub(crate) object_type: String,
    pub(crate) id: String,
    pub(crate) written: Vec<String>,
}

pub(crate) struct ShownNow<'a, E: SqlEngine> {
    host: &'a DevHost<E>,
    store: &'a HostStore<E>,
    reader: &'a str,
    rows: BTreeMap<(String, String), Option<NornQueriedRecord>>,
}

impl<'a, E: SqlEngine> ShownNow<'a, E> {
    pub(crate) const fn new(
        host: &'a DevHost<E>,
        store: &'a HostStore<E>,
        reader: &'a str,
    ) -> Self {
        Self {
            host,
            store,
            reader,
            rows: BTreeMap::new(),
        }
    }

    fn row(&mut self, object_type: &str, id: &str) -> Result<Option<&NornQueriedRecord>, Refusal> {
        let key = (object_type.to_owned(), id.to_owned());
        if !self.rows.contains_key(&key) {
            let row = shown(self.host, self.store, self.reader, (object_type, id))?;
            self.rows.insert(key.clone(), row);
        }
        Ok(self.rows.get(&key).and_then(Option::as_ref))
    }

    pub(crate) fn sights(
        &mut self,
        subjects: Vec<Subject>,
        given: &BTreeMap<String, u64>,
    ) -> Result<BTreeMap<String, RecordSight>, Refusal> {
        subjects
            .into_iter()
            .map(|subject| {
                let row = self.row(&subject.object_type, &subject.id)?;
                let written = subject
                    .written
                    .into_iter()
                    .map(|field| {
                        let clear = row.is_some_and(|row| in_the_clear(row, &field));
                        (field, clear)
                    })
                    .collect();
                let acted_on = self
                    .store
                    .read()
                    .version(MAIN_WORLD, &subject.object_type, &subject.id)
                    .map_err(Refusal::host)?;
                let given = given
                    .get(&subject.binding)
                    .map_or(GivenVersion::NotGiven, |version| {
                        GivenVersion::Version(*version)
                    });
                let sight = RecordSight {
                    object_type: subject.object_type,
                    object_id: subject.id,
                    given,
                    acted_on,
                    written,
                    opened: BTreeMap::new(),
                };
                Ok((subject.binding, sight))
            })
            .collect()
    }
}

impl<E: SqlEngine> ShownNow<'_, E> {
    pub(crate) fn withhold(
        &mut self,
        (object_type, id): (&str, &str),
        values: &mut RuntimeObject,
    ) -> Result<Vec<String>, Refusal> {
        let declared = self
            .store
            .model()
            .effective_property_markings(object_type)
            .map_err(Refusal::host)?;
        let row = self.row(object_type, id)?;
        let withheld: Vec<String> = values
            .keys()
            .filter(|field| {
                declared.get(*field).is_none_or(|marks| !marks.is_empty())
                    || !row.is_some_and(|row| in_the_clear(row, field))
            })
            .cloned()
            .collect();
        values.retain(|field, _| !withheld.contains(field));
        Ok(withheld)
    }
}

fn in_the_clear(row: &NornQueriedRecord, field: &str) -> bool {
    !row.withheld
        && !row.withheld_properties.iter().any(|name| name == field)
        && !row.masked.contains_key(field)
}

pub(crate) fn compared<E: SqlEngine>(
    now: &mut ShownNow<'_, E>,
    marks: &SeenMarks,
    given: Vec<GivenMark>,
) -> Result<(SeenRecords, BTreeMap<String, u64>), Refusal> {
    let (store, reader) = (now.store, now.reader);
    let (mut records, mut versions) = (BTreeMap::new(), BTreeMap::new());
    for GivenMark {
        binding,
        record,
        mark,
    } in given
    {
        let seen = match record {
            None => SeenRecord::Unusable,
            Some((object_type, id)) => match now.row(&object_type, &id)? {
                None => SeenRecord::Gone,
                Some(row) => {
                    let properties = properties(store, &row.object_type)?;
                    let (seen, version) = marks.compare(reader, &properties, row, &mark)?;
                    if let Some(version) = version {
                        versions.insert(binding.clone(), version);
                    }
                    seen
                }
            },
        };
        records.insert(binding, seen);
    }
    Ok((SeenRecords::Given(records), versions))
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
            (asked == digests.len()).then(|| (version, digests.clone()))
        );
        content.push(0);
        assert_eq!(digests_in(&content, digests.len()), None);
    }
}
