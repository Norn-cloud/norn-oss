use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context as _, Result, ensure};
use http::HeaderMap;
use norn_cell::search::types::{SearchError, SearchMode, SearchQuery, SearchResponse};
use norn_cell_rivet::blob_store::{
    BlobError, DisaggregatedBlobStore, InMemoryBlobStore, ObjectVersion, StorageScope,
};
use norn_cell_rivet::search_actor::{
    SEARCH_DEFAULT_CACHE_BYTES, SearchActorService, SearchCompactRequest, SearchIndexRequest,
    SearchTombstone,
};

use super::{demo_scope, make_search_doc, search_test_build_config};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cut {
    Before,
    After,
    Stale,
    Corrupt,
}

#[derive(Debug, Default)]
struct Store {
    data: InMemoryBlobStore,
    armed: Mutex<Option<Cut>>,
}

impl Store {
    fn replace(&self, cut: Option<Cut>) -> Option<Cut> {
        std::mem::replace(
            &mut *self.armed.lock().unwrap_or_else(PoisonError::into_inner),
            cut,
        )
    }

    fn actor(self: &Arc<Self>) -> Result<SearchActorService> {
        Ok(SearchActorService::new(
            Arc::<Self>::clone(self),
            demo_scope(),
            SEARCH_DEFAULT_CACHE_BYTES,
        )?)
    }
}

#[async_trait::async_trait]
impl DisaggregatedBlobStore for Store {
    fn storage_scope(&self, prefix: &str) -> Arc<StorageScope> {
        self.data.storage_scope(prefix)
    }

    async fn put_create(&self, key: &str, bytes: Vec<u8>) -> Result<ObjectVersion, BlobError> {
        self.data.put_create(key, bytes).await
    }

    async fn put_cas(
        &self,
        key: &str,
        expected: Option<&ObjectVersion>,
        bytes: Vec<u8>,
    ) -> Result<ObjectVersion, BlobError> {
        match self.replace(None) {
            Some(Cut::Before) => Err(BlobError::Io("before publication".to_owned())),
            Some(Cut::After) => {
                self.data.put_cas(key, expected, bytes).await?;
                Err(BlobError::Io("lost reply".to_owned()))
            }
            Some(Cut::Stale) => {
                let stale = ObjectVersion {
                    e_tag: "stale".to_owned(),
                };
                self.data.put_cas(key, Some(&stale), bytes).await
            }
            None | Some(Cut::Corrupt) => self.data.put_cas(key, expected, bytes).await,
        }
    }

    async fn get(&self, key: &str) -> Result<(Vec<u8>, ObjectVersion), BlobError> {
        self.data.get(key).await
    }

    async fn get_range(&self, key: &str, start: u64, end: u64) -> Result<Vec<u8>, BlobError> {
        let mut bytes = self.data.get_range(key, start, end).await?;
        if self
            .armed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take_if(|cut| *cut == Cut::Corrupt)
            .is_some()
            && let Some(byte) = bytes.first_mut()
        {
            *byte ^= 1;
        }
        Ok(bytes)
    }

    async fn delete(&self, key: &str) -> Result<bool, BlobError> {
        self.data.delete(key).await
    }
}

fn request(seq: u64, id: &str, victim: Option<(&str, u64)>) -> SearchIndexRequest {
    SearchIndexRequest {
        world: "main".to_owned(),
        frontier_commit_seq: seq,
        policy_hash: "p".repeat(64),
        segment_id: format!("edit-{seq}"),
        analyzer: None,
        embedding: None,
        build_config: Some(search_test_build_config()),
        documents: vec![make_search_doc(
            0,
            id,
            seq,
            seq,
            &format!("ledger entry {seq}"),
            "redacted ledger",
        )],
        tombstones: victim
            .into_iter()
            .map(|(key, version)| SearchTombstone {
                object_type: "doc.Note".to_owned(),
                object_id: key.to_owned(),
                version,
            })
            .collect(),
    }
}

#[derive(Clone, Default)]
pub(super) struct Projections(Arc<Mutex<BTreeMap<String, u64>>>);

impl Projections {
    fn publish(&self, id: &str, version: u64) {
        let mut versions = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if version == 1 {
            versions.clear();
        }
        versions.insert(id.to_owned(), version);
    }

    pub(super) fn note(&self, id: &str, role: &str) -> serde_json::Value {
        let Some(version) = self
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .copied()
        else {
            return serde_json::Value::Null;
        };
        let limited = role == "limited";
        let title = format!("ledger entry {version}");
        let values = if limited {
            serde_json::json!({"title":title})
        } else {
            serde_json::json!({"title":title,"body":"redacted ledger","status":"active"})
        };
        super::super::note_projection(
            id,
            version.saturating_add(u64::from(role == "stale")),
            !matches!(role, "viewer" | "limited" | "stale"),
            limited,
            &values,
        )
    }
}

struct Readers {
    full: HeaderMap,
    limited: HeaderMap,
    revoked: HeaderMap,
    stale: HeaderMap,
}

impl Readers {
    fn signed(issue: &impl Fn(&str) -> String) -> Result<Self> {
        let headers = |role: &str| -> Result<HeaderMap> {
            let mut headers = HeaderMap::new();
            headers.insert("authorization", issue(role).parse()?);
            Ok(headers)
        };
        Ok(Self {
            full: headers("viewer")?,
            limited: headers("limited")?,
            revoked: headers("member")?,
            stale: headers("stale")?,
        })
    }
}

fn query() -> SearchQuery {
    SearchQuery {
        mode: SearchMode::Bm25Exhaustive,
        text: Some("ledger".to_owned()),
        vector: None,
        substring: None,
        filters: Vec::new(),
        top_k: 8,
        include_snippets: true,
    }
}

fn check_live_hits(result: &SearchResponse, live: &BTreeMap<String, u64>) -> Result<()> {
    ensure!(!live.is_empty());
    ensure!(
        result.hits.len() == live.len() && result.total_hits == u64::try_from(live.len())?,
        "expected {live:?}, got {result:?}"
    );
    let mut remaining = live.clone();
    for hit in &result.hits {
        ensure!(hit.object_type == "doc.Note");
        ensure!(
            remaining.remove(&hit.object_id) == Some(hit.version),
            "unexpected hit {hit:?}"
        );
        ensure!(hit.score.is_finite() && hit.score > 0.0);
    }
    ensure!(remaining.is_empty());
    Ok(())
}

async fn check_search(
    actor: &SearchActorService,
    live: &BTreeMap<String, u64>,
    readers: &Readers,
) -> Result<()> {
    let mut ranked = query();
    let mut exhaustive = None;
    for mode in [SearchMode::Bm25Exhaustive, SearchMode::Bm25Wand] {
        ranked.mode = mode;
        let result = actor.governed_query(&ranked, &readers.full).await?;
        check_live_hits(&result, live).with_context(|| format!("unrestricted {mode:?}"))?;
        if let Some(expected) = &exhaustive {
            ensure!(
                &result == expected,
                "ranking changed from {expected:?} to {result:?}"
            );
        }
        exhaustive = Some(result);
        let hidden = actor.governed_query(&ranked, &readers.limited).await?;
        ensure!(
            hidden.hits.is_empty() && hidden.total_hits == 0,
            "limited {mode:?}: {hidden:?}"
        );
    }
    let body_query = SearchQuery {
        mode: SearchMode::Trigram,
        text: None,
        substring: Some("redacted".to_owned()),
        ..query()
    };
    let body = actor.governed_query(&body_query, &readers.full).await?;
    check_live_hits(&body, live).context("unrestricted body")?;
    ensure!(
        body.hits
            .iter()
            .all(|hit| hit.snippet.as_deref() == Some("body: redacted ledger"))
    );
    let hidden = actor.governed_query(&body_query, &readers.limited).await?;
    ensure!(
        hidden.hits.is_empty() && hidden.total_hits == 0,
        "masked body: {hidden:?}"
    );
    let title_query = SearchQuery {
        substring: Some("ledger".to_owned()),
        ..body_query.clone()
    };
    let titles = actor.governed_query(&title_query, &readers.limited).await?;
    check_live_hits(&titles, live).context("visible titles")?;
    for hit in titles.hits {
        let expected = format!("title: ledger entry {}", hit.version);
        ensure!(
            hit.snippet.as_ref() == Some(&expected),
            "masked snippet: {hit:?}"
        );
        ensure!(
            hit.score.to_bits() == 1_f64.to_bits(),
            "masked score: {hit:?}"
        );
    }
    for req in [&ranked, &title_query, &body_query] {
        for (role, headers) in [("revoked", &readers.revoked), ("stale", &readers.stale)] {
            let denied = actor.governed_query(req, headers).await?;
            ensure!(
                denied.total_hits == 0 && denied.hits.is_empty(),
                "{role} {:?}: {denied:?}",
                req.mode
            );
        }
    }
    Ok(())
}

async fn check(
    actor: &SearchActorService,
    readers: &Readers,
    live: &BTreeMap<String, u64>,
    seq: u64,
    generation: u64,
) -> Result<()> {
    let head = actor
        .load_manifest()
        .await?
        .context("missing manifest")?
        .manifest;
    ensure!((head.generation, head.frontier_commit_seq) == (generation, seq));
    check_search(actor, live, readers)
        .await
        .with_context(|| format!("generation {generation}, frontier {seq}"))
}

pub(super) async fn exercise(
    mut seed: u64,
    rows: &Projections,
    issue: &impl Fn(&str) -> String,
) -> Result<u32> {
    let readers = Readers::signed(issue)?;
    let store = Arc::new(Store::default());
    let mut actor = store.actor()?;
    actor.index_segment(&request(1, "note-0", None)).await?;
    let mut live = BTreeMap::from([("note-0".to_owned(), 1)]);
    rows.publish("note-0", 1);
    check(&actor, &readers, &live, 1, 1).await?;
    let mut schedule = [
        Cut::Before,
        Cut::After,
        Cut::Stale,
        Cut::Stale,
        Cut::After,
        Cut::Before,
    ];
    super::shuffle(&mut schedule, &mut seed);
    let mut completed = 0_u32;
    for (seq, cut) in (2_u64..).zip(schedule) {
        let id = format!("note-{}", super::draw(&mut seed) & 3);
        let victim = if seq.is_multiple_of(2) {
            live.iter()
                .find(|(k, _)| **k != id)
                .map(|(key, v)| (key.clone(), *v))
        } else {
            None
        };
        let mut req = request(seq, &id, victim.as_ref().map(|(k, v)| (k.as_str(), *v)));
        let staged = actor.segment_key(&req.segment_id);
        let parent = actor
            .load_manifest()
            .await?
            .context("missing parent")?
            .sha256;
        ensure!(store.replace(Some(cut)).is_none());
        let res = actor.index_segment(&req).await;
        ensure!(store.replace(None).is_none());
        match cut {
            Cut::Stale => ensure!(
                matches!(res, Err(SearchError::ManifestConflict { generation, .. }) if generation == seq)
            ),
            Cut::Before | Cut::After | Cut::Corrupt => {
                ensure!(matches!(res, Err(SearchError::Storage(_))));
            }
        }
        ensure!(store.get(&staged).await.is_ok());
        drop(actor);
        actor = store.actor()?;
        if cut != Cut::After {
            let previous = seq.saturating_sub(1);
            check(&actor, &readers, &live, previous, previous)
                .await
                .with_context(|| format!("before retry of {cut:?} at {seq}"))?;
            req.segment_id.push_str("-retry");
            ensure!(actor.index_segment(&req).await?.generation == seq);
            ensure!(matches!(
                store.get(&staged).await,
                Err(BlobError::NotFound(_))
            ));
        }
        let head = actor
            .load_manifest()
            .await?
            .context("missing publication")?;
        ensure!(head.manifest.parent_manifest_sha256.as_ref() == Some(&parent));
        if let Some((key, _)) = victim {
            live.remove(&key);
        }
        rows.publish(&id, seq);
        live.insert(id, seq);
        check(&actor, &readers, &live, seq, seq)
            .await
            .with_context(|| format!("{cut:?} at {seq}"))?;
        actor = store.actor()?;
        ensure!(store.replace(Some(Cut::Corrupt)).is_none());
        ensure!(matches!(
            actor.governed_query(&query(), &readers.full).await,
            Err(SearchError::DigestMismatch { .. })
        ));
        ensure!(store.replace(None).is_none());
        check(&actor, &readers, &live, seq, seq)
            .await
            .with_context(|| format!("after rejected read for {cut:?} at {seq}"))?;
        completed = completed.saturating_add(1);
    }
    let frontier = u64::from(completed).saturating_add(1);
    let compact = actor.compact(&SearchCompactRequest::default()).await?;
    ensure!(compact.live_doc_count == u64::try_from(live.len())? && compact.segment_count == 1);
    check(
        &store.actor()?,
        &readers,
        &live,
        frontier,
        frontier.saturating_add(1),
    )
    .await?;
    Ok(completed)
}
