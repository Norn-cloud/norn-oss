use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context as _, Result, ensure};
use norn_cell::search::types::{SearchError, SearchMode, SearchQuery};
use norn_cell_rivet::blob_store::{
    BlobError, DisaggregatedBlobStore, InMemoryBlobStore, ObjectVersion, StorageScope,
};
use norn_cell_rivet::search_actor::{
    FieldVisibilityMask, SEARCH_DEFAULT_CACHE_BYTES, SearchActorService, SearchCompactRequest,
    SearchIndexRequest, SearchQueryRequest, SearchTombstone,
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

fn query() -> SearchQueryRequest {
    let visibility: Vec<_> = (0..4)
        .map(|id| ("doc.Note".to_owned(), format!("note-{id}")))
        .collect();
    SearchQueryRequest {
        query: SearchQuery {
            mode: SearchMode::Bm25Exhaustive,
            text: Some("ledger".to_owned()),
            vector: None,
            substring: None,
            filters: Vec::new(),
            top_k: 8,
            include_snippets: true,
        },
        field_masks: visibility
            .iter()
            .map(|(ty, id)| FieldVisibilityMask {
                object_type: ty.clone(),
                object_id: id.clone(),
                fields: vec!["title".to_owned()],
            })
            .collect(),
        visibility,
    }
}

async fn check(
    actor: &SearchActorService,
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
    let mut req = query();
    for mode in [SearchMode::Bm25Exhaustive, SearchMode::Bm25Wand] {
        req.query.mode = mode;
        let result = actor.query(&req).await?;
        ensure!(result.hits.len() == live.len() && result.total_hits == u64::try_from(live.len())?);
        let mut remaining = live.clone();
        for hit in result.hits {
            ensure!(hit.object_type == "doc.Note");
            ensure!(remaining.remove(&hit.object_id) == Some(hit.version));
            let snippet = hit.snippet.context("missing visible title")?;
            ensure!(snippet.contains("ledger") && !snippet.contains("redacted"));
        }
        ensure!(remaining.is_empty());
    }
    req.visibility.clear();
    req.field_masks.clear();
    let revoked = actor.query(&req).await?;
    ensure!(revoked.total_hits == 0 && revoked.hits.is_empty());
    Ok(())
}

pub(super) async fn exercise(mut seed: u64) -> Result<u32> {
    let store = Arc::new(Store::default());
    let mut actor = store.actor()?;
    actor.index_segment(&request(1, "note-0", None)).await?;
    let mut live = BTreeMap::from([("note-0".to_owned(), 1)]);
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
            check(&actor, &live, previous, previous).await?;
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
        live.insert(id, seq);
        check(&actor, &live, seq, seq)
            .await
            .with_context(|| format!("{cut:?} at {seq}"))?;
        actor = store.actor()?;
        ensure!(store.replace(Some(Cut::Corrupt)).is_none());
        ensure!(matches!(
            actor.query(&query()).await,
            Err(SearchError::DigestMismatch { .. })
        ));
        ensure!(store.replace(None).is_none());
        check(&actor, &live, seq, seq).await?;
        completed = completed.saturating_add(1);
    }
    let frontier = u64::from(completed).saturating_add(1);
    let compact = actor.compact(&SearchCompactRequest::default()).await?;
    ensure!(compact.live_doc_count == u64::try_from(live.len())? && compact.segment_count == 1);
    check(&store.actor()?, &live, frontier, frontier.saturating_add(1)).await?;
    Ok(completed)
}
