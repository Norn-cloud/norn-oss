use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use futures_util::StreamExt as _;
use norn_api::scope::CellScope;
use norn_cell::search::{
    HeldMeaning, LiveDocRef, ReadableText, SearchError, SearchHit, SearchQuery, SearchSnapshot,
    StoredDocFields, VisibilitySet, related,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use crate::blob_store::{BlobError, ObjectVersion};
use crate::meaning_endpoint::{MOST_TEXT, MeaningEndpoint, NoVector};
use crate::search_actor::{Readership, SearchActorService};
use crate::search_follow::whole;

const MAGIC: &[u8; 4] = b"NMV1";
const HASH: usize = 32;
const PIN: usize = 64;
const AROUND: usize = MAGIC.len() + PIN + 8 + HASH;
const MOST_RELATED: usize = 5;
const ASKED_TOGETHER: usize = 4;
const READ_TOGETHER: usize = 1_024;
const SAVED_TOGETHER: usize = 256;
const MOST_TOGETHER: usize = 4_096;
const QUERY_WAITS: Duration = Duration::from_millis(300);
const RECORD_WAITS: Duration = Duration::from_secs(20);
const SHORTEST_REST: Duration = Duration::from_secs(5);
const LONGEST_REST: Duration = Duration::from_secs(300);

type Key = [u8; HASH];
type Vectors = BTreeMap<Key, Option<Arc<[i16]>>>;
type Texts = BTreeMap<(u64, Key), String>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[doc = "`pub enum Meaning`"]
pub enum Meaning {
    #[doc = "`Used`"]
    Used,
    #[doc = "`CatchingUp`"]
    CatchingUp,
    #[doc = "`Unavailable`"]
    Unavailable,
}

#[derive(Debug)]
pub(crate) struct ReadText {
    place: (usize, u32),
    object_type: String,
    object_id: String,
    version: u64,
    key: Key,
}

impl ReadText {
    pub(crate) fn size(&self) -> usize {
        size_of::<Self>()
            .saturating_add(self.object_type.len())
            .saturating_add(self.object_id.len())
    }
}

#[derive(Debug, Default)]
struct Table {
    stored: Option<ObjectVersion>,
    vectors: Vectors,
}

#[derive(Debug, Default)]
struct Rest {
    until: Option<Instant>,
    failures: u32,
}

#[derive(Debug, Default)]
pub(crate) struct Meanings {
    endpoint: Option<Arc<MeaningEndpoint>>,
    table: Mutex<Option<Arc<Table>>>,
    filled: Mutex<Option<String>>,
    rest: Mutex<Rest>,
    failed: Mutex<BTreeMap<Key, u64>>,
}

fn text_of(fields: &StoredDocFields) -> Option<String> {
    let values: Vec<&str> = fields.text_fields.values().map(String::as_str).collect();
    let text: String = values.join("\n").trim().chars().take(MOST_TEXT).collect();
    (!text.is_empty()).then_some(text)
}

fn key_of(pin: &str, (object_type, object_id): &(String, String), text: &str) -> Key {
    let mut hash = Sha256::new();
    for part in [pin, object_type, object_id, text] {
        hash.update(u64::try_from(part.len()).unwrap_or(u64::MAX).to_le_bytes());
        hash.update(part.as_bytes());
    }
    hash.finalize().into()
}

fn encode(pin: &str, dims: u32, vectors: &Vectors) -> Vec<u8> {
    let count = u32::try_from(vectors.len()).unwrap_or(u32::MAX);
    let mut out = MAGIC.to_vec();
    out.extend_from_slice(pin.as_bytes());
    out.extend_from_slice(&dims.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    for (key, vector) in vectors {
        out.extend_from_slice(key);
        out.push(u8::from(vector.is_some()));
        for part in vector.iter().flat_map(|vector| vector.iter()) {
            out.extend_from_slice(&part.to_le_bytes());
        }
    }
    let sum = Sha256::digest(&out);
    out.extend_from_slice(&sum);
    out
}

fn decode(bytes: &[u8], pin: &str, dims: u32) -> Option<Vectors> {
    let (body, sum) = bytes.split_last_chunk::<HASH>()?;
    if Sha256::digest(body).as_slice() != sum {
        return None;
    }
    let rest = body.strip_prefix(MAGIC)?;
    let (held_pin, rest) = rest.split_at_checked(PIN)?;
    let (held_dims, rest) = rest.split_first_chunk::<4>()?;
    let (count, mut rest) = rest.split_first_chunk::<4>()?;
    if held_pin != pin.as_bytes() || u32::from_le_bytes(*held_dims) != dims {
        return None;
    }
    let width = usize::try_from(dims).ok()?.checked_mul(2)?;
    let mut vectors = Vectors::new();
    for _entry in 0..u32::from_le_bytes(*count) {
        let (key, after) = rest.split_first_chunk::<HASH>()?;
        let (made, after) = after.split_first()?;
        let (raw, after) = after.split_at_checked(if *made == 0 { 0 } else { width })?;
        let parts = raw.as_chunks::<2>().0.iter().copied();
        let vector = (*made != 0).then(|| parts.map(i16::from_le_bytes).collect());
        vectors.insert(*key, vector);
        rest = after;
    }
    rest.is_empty().then_some(vectors)
}

impl Meanings {
    pub(crate) fn new(endpoint: Option<Arc<MeaningEndpoint>>) -> Self {
        Self {
            endpoint,
            ..Self::default()
        }
    }

    pub(crate) fn texts(
        &self,
        live: &BTreeMap<(String, String), LiveDocRef>,
        docs: &BTreeMap<(usize, u32), StoredDocFields>,
        whole: &VisibilitySet,
    ) -> Vec<ReadText> {
        let Some(endpoint) = &self.endpoint else {
            return Vec::new();
        };
        live.iter()
            .filter(|(name, _)| whole.permits_key(name))
            .filter_map(|(name, live)| {
                let place = (live.segment_idx, live.doc_id);
                let text = text_of(docs.get(&place)?)?;
                Some(ReadText {
                    place,
                    object_type: name.0.clone(),
                    object_id: name.1.clone(),
                    version: live.version,
                    key: key_of(endpoint.pin(), name, &text),
                })
            })
            .collect()
    }

    fn rests(&self) -> bool {
        let rest = self.rest.lock().unwrap_or_else(PoisonError::into_inner);
        rest.until.is_some_and(|until| Instant::now() < until)
    }

    fn worked(&self, worked: bool) {
        let mut rest = self.rest.lock().unwrap_or_else(PoisonError::into_inner);
        if worked {
            *rest = Rest::default();
            return;
        }
        let pause =
            SHORTEST_REST.saturating_mul(1_u32.checked_shl(rest.failures).unwrap_or(u32::MAX));
        rest.failures = rest.failures.saturating_add(1);
        rest.until = Instant::now().checked_add(pause.min(LONGEST_REST));
    }

    fn failed_at(&self, key: &Key) -> Option<u64> {
        let failed = self.failed.lock().unwrap_or_else(PoisonError::into_inner);
        failed.get(key).copied()
    }

    fn fails(&self, key: Key) {
        let mut failed = self.failed.lock().unwrap_or_else(PoisonError::into_inner);
        let last = failed.values().max().copied().unwrap_or_default();
        failed.insert(key, last.saturating_add(1));
    }

    fn forget(&self, still: &BTreeSet<Key>, made: &Vectors) {
        let mut failed = self.failed.lock().unwrap_or_else(PoisonError::into_inner);
        failed.retain(|key, _| still.contains(key) && !made.contains_key(key));
    }

    fn is_filled(&self, manifest: &str) -> bool {
        let filled = self.filled.lock().unwrap_or_else(PoisonError::into_inner);
        filled.as_deref() == Some(manifest)
    }

    fn keep(&self, table: Table) {
        let mut held = self.table.lock().unwrap_or_else(PoisonError::into_inner);
        *held = Some(Arc::new(table));
    }
}

struct Wanted {
    live: BTreeSet<Key>,
    fresh: Texts,
    again: Texts,
}

fn stored_bytes(records: usize, dims: u32) -> usize {
    let width = usize::try_from(dims)
        .unwrap_or(usize::MAX)
        .saturating_mul(2);
    let each = width.saturating_add(HASH).saturating_add(1);
    records.saturating_mul(each).saturating_add(AROUND)
}

async fn settled(
    endpoint: &MeaningEndpoint,
    scope: &CellScope,
    text: &str,
) -> Result<Option<Arc<[i16]>>, NoVector> {
    match endpoint.record(scope, text, RECORD_WAITS).await {
        Err(NoVector::Refused) => {}
        answer => return answer.map(|vector| Some(vector.into())),
    }
    let other = if text == "ready" { "works" } else { "ready" };
    endpoint.record(scope, other, RECORD_WAITS).await?;
    match endpoint.record(scope, text, RECORD_WAITS).await {
        Err(NoVector::Refused) => Ok(None),
        answer => answer.map(|vector| Some(vector.into())),
    }
}

impl SearchActorService {
    fn meaning_path(&self) -> String {
        format!("{}/meaning.nmv", self.prefix)
    }

    async fn meaning_table(&self, endpoint: &MeaningEndpoint) -> Result<Arc<Table>, SearchError> {
        let held = {
            let held = self.meanings.table.lock();
            held.unwrap_or_else(PoisonError::into_inner).clone()
        };
        if let Some(held) = held {
            return Ok(held);
        }
        let table = match self.store().get(&self.meaning_path()).await {
            Ok((bytes, stored)) => Table {
                stored: Some(stored),
                vectors: Some(bytes)
                    .filter(|bytes| bytes.len() <= endpoint.most_bytes())
                    .and_then(|bytes| decode(&bytes, endpoint.pin(), endpoint.dims()))
                    .unwrap_or_default(),
            },
            Err(BlobError::NotFound(_)) => Table::default(),
            Err(error) => return Err(SearchError::Storage(error.to_string())),
        };
        let mut held = self
            .meanings
            .table
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Ok(Arc::clone(held.get_or_insert_with(|| Arc::new(table))))
    }

    #[doc = "`pub async fn meant(&self, query: &SearchQuery) -> Option<Vec<i16>>`"]
    pub async fn meant(&self, query: &SearchQuery) -> Option<Vec<i16>> {
        let endpoint = self.meanings.endpoint.as_ref()?;
        let text: String = query
            .text
            .as_deref()?
            .trim()
            .chars()
            .take(MOST_TEXT)
            .collect();
        if text.is_empty() {
            return None;
        }
        endpoint
            .question(&self.scope, &text, QUERY_WAITS)
            .await
            .ok()
    }

    pub(crate) async fn related(
        &self,
        snapshot: &SearchSnapshot<'_>,
        readership: &Readership,
        query: &SearchQuery,
        meant: &[i16],
        found: &[SearchHit],
    ) -> Result<Option<Vec<SearchHit>>, SearchError> {
        let Some(endpoint) = &self.meanings.endpoint else {
            return Ok(None);
        };
        let Ok(table) = self.meaning_table(endpoint).await else {
            return Ok(None);
        };
        let matching = if query.filters.is_empty() {
            None
        } else {
            let whole = readership.disclosures.whole();
            Some(snapshot.matching_records(self, &whole, query).await?)
        };
        let readable = readership
            .texts
            .iter()
            .filter(|text| matching.as_ref().is_none_or(|it| it.contains(&text.place)))
            .map(|text| ReadableText {
                object_type: &text.object_type,
                object_id: &text.object_id,
                version: text.version,
                meaning: match table.vectors.get(&text.key) {
                    None => HeldMeaning::Missing,
                    Some(None) => HeldMeaning::Refused,
                    Some(Some(vector)) => HeldMeaning::Vector(vector),
                },
            });
        Ok(related(
            meant,
            endpoint.floor(),
            MOST_RELATED,
            readable,
            found,
        ))
    }

    async fn wanted(
        &self,
        endpoint: &MeaningEndpoint,
        table: &Table,
        most: usize,
    ) -> Result<Option<(String, Wanted)>, SearchError> {
        let reader = self.coordination.gate.read().await;
        let Some(loaded) = self.load_manifest().await? else {
            return Ok(None);
        };
        if self.meanings.is_filled(&loaded.sha256) || whole(&loaded.manifest).is_err() {
            return Ok(None);
        }
        let snapshot = SearchSnapshot::open(self, &loaded.manifest).await?;
        drop(reader);
        let live: Vec<_> = snapshot.live_records().into_iter().collect();
        let mut wanted = Wanted {
            live: BTreeSet::new(),
            fresh: Texts::new(),
            again: Texts::new(),
        };
        for some in live.chunks(READ_TOGETHER) {
            let places = some.iter().map(|(_, live)| (live.segment_idx, live.doc_id));
            let docs = snapshot.stored_fields(self, places).await?;
            for (name, live) in some {
                let fields = docs.get(&(live.segment_idx, live.doc_id));
                let Some(text) = fields.and_then(text_of) else {
                    continue;
                };
                let key = key_of(endpoint.pin(), name, &text);
                if !table.vectors.contains_key(&key) {
                    let (texts, place) = match self.meanings.failed_at(&key) {
                        None => (&mut wanted.fresh, 0),
                        Some(turn) => (&mut wanted.again, turn),
                    };
                    texts.insert((place, key), text);
                    if texts.len() > most {
                        texts.pop_last();
                    }
                }
                wanted.live.insert(key);
            }
        }
        Ok(Some((loaded.sha256, wanted)))
    }

    #[doc = "`pub async fn fill_meanings(&self) -> Result<(), SearchError>`\n\n# Errors\n\n`Result<(), SearchError>`"]
    pub async fn fill_meanings(&self) -> Result<(), SearchError> {
        let Some(endpoint) = self.meanings.endpoint.as_ref() else {
            return Ok(());
        };
        if self.meanings.rests() {
            return Ok(());
        }
        let filled = self.fill_from(endpoint).await;
        self.meanings.worked(filled.is_ok());
        filled
    }

    async fn fill_from(&self, endpoint: &MeaningEndpoint) -> Result<(), SearchError> {
        loop {
            let table = self.meaning_table(endpoint).await?;
            let most = table.vectors.len().div_ceil(4);
            let most = most.clamp(SAVED_TOGETHER, MOST_TOGETHER);
            let Some((manifest, wanted)) = self.wanted(endpoint, &table, most).await? else {
                return Ok(());
            };
            if stored_bytes(wanted.live.len(), endpoint.dims()) > endpoint.most_bytes() {
                return Err(SearchError::Storage(format!(
                    "{} records are too many to search by meaning",
                    wanted.live.len()
                )));
            }
            let held = table.vectors.iter();
            let mut vectors: Vectors = held
                .filter(|(key, _)| wanted.live.contains(*key))
                .map(|(key, vector)| (*key, vector.clone()))
                .collect();
            let kept = vectors.len();
            let complete = wanted.fresh.is_empty() && wanted.again.is_empty();
            let fresh = self
                .ask_for(endpoint, wanted.fresh, ASKED_TOGETHER, &mut vectors)
                .await;
            let again = self.ask_for(endpoint, wanted.again, 1, &mut vectors).await;
            self.meanings.forget(&wanted.live, &vectors);
            let progress = vectors.len() > kept;
            if vectors.len() != kept || kept != table.vectors.len() {
                self.save_meanings(endpoint, &table, vectors).await?;
            }
            if progress {
                self.meanings.worked(true);
            }
            fresh.and(again)?;
            if complete {
                let filled = self.meanings.filled.lock();
                *filled.unwrap_or_else(PoisonError::into_inner) = Some(manifest);
                return Ok(());
            }
        }
    }

    async fn ask_for(
        &self,
        endpoint: &MeaningEndpoint,
        texts: Texts,
        together: usize,
        vectors: &mut Vectors,
    ) -> Result<(), SearchError> {
        let stopped = AtomicBool::new(false);
        let mut asked =
            futures_util::stream::iter(texts)
                .take_while(|_| std::future::ready(!stopped.load(Ordering::Relaxed)))
                .map(|((_, key), text)| async move {
                    (key, settled(endpoint, &self.scope, &text).await)
                })
                .buffer_unordered(together);
        let mut trouble = None;
        while let Some((key, answer)) = asked.next().await {
            match answer {
                Ok(vector) => {
                    vectors.insert(key, vector);
                }
                Err(why) => {
                    stopped.store(true, Ordering::Relaxed);
                    self.meanings.fails(key);
                    trouble = Some(why);
                }
            }
        }
        trouble.map_or(Ok(()), |why| {
            Err(SearchError::Storage(format!(
                "the embeddings endpoint: {why}"
            )))
        })
    }

    async fn save_meanings(
        &self,
        endpoint: &MeaningEndpoint,
        from: &Table,
        vectors: Vectors,
    ) -> Result<(), SearchError> {
        let bytes = encode(endpoint.pin(), endpoint.dims(), &vectors);
        let saved = self
            .store()
            .put_cas(&self.meaning_path(), from.stored.as_ref(), bytes)
            .await;
        match saved {
            Ok(stored) => {
                self.meanings.keep(Table {
                    stored: Some(stored),
                    vectors,
                });
                Ok(())
            }
            Err(error) => {
                let held = self.meanings.table.lock();
                *held.unwrap_or_else(PoisonError::into_inner) = None;
                Err(SearchError::Storage(error.to_string()))
            }
        }
    }
}
