use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::Result;
use norn_cell::MAIN_WORLD;
use norn_cell::search::manifest::{MANIFEST_FORMAT, SearchManifest};
use norn_cell::search::segment::{SegmentBuildConfig, SegmentBuilder};
use norn_cell::search::{AnalyzerPin, Followed, Removed, SearchChanges, SearchError};
use rivetkit::{Action, Ctx, Handler};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::actor::CellActor;
use crate::search_actor::{LoadedSearchManifest, SearchActorService, SearchCompactRequest};

const QUERY_WAITS: Duration = Duration::from_secs(2);
const MOST_SEGMENTS: usize = 16;

#[derive(Debug, Serialize, Deserialize)]
pub struct ReadSearchChanges {
    followed: Option<Followed>,
}

impl Action for ReadSearchChanges {
    const NAME: &'static str = "norn.search-changes";
    type Output = SearchChanges;
}

impl Handler<ReadSearchChanges> for CellActor {
    async fn handle(
        self: Arc<Self>,
        ctx: Ctx<Self>,
        action: ReadSearchChanges,
    ) -> Result<SearchChanges> {
        self.search_changes(&ctx, action.followed).await
    }
}

pub(crate) async fn caught_up(
    service: &Arc<SearchActorService>,
    following: &Arc<Mutex<()>>,
) -> bool {
    let (service, following) = (Arc::clone(service), Arc::clone(following));
    let follow = tokio::spawn(async move {
        let _one = following.lock().await;
        let ask = |followed| ask_cell(&service, followed);
        service
            .follow(ask)
            .await
            .inspect_err(|error| tracing::warn!(%error, "the search index is behind its cell"))
            .is_ok()
    });
    matches!(
        tokio::time::timeout(QUERY_WAITS, follow).await,
        Ok(Ok(true))
    )
}

async fn ask_cell(
    service: &SearchActorService,
    followed: Option<Followed>,
) -> Result<SearchChanges, SearchError> {
    let unread = |why: String| SearchError::Storage(format!("the cell's changes: {why}"));
    let cell =
        crate::access::cell_handle(&service.scope).map_err(|()| unread("no client".to_owned()))?;
    let asked = serde_json::to_value(ReadSearchChanges { followed })
        .map_err(|error| unread(error.to_string()))?;
    let answer = cell
        .action(ReadSearchChanges::NAME, vec![asked])
        .await
        .map_err(|error| unread(format!("{error:#}")))?;
    serde_json::from_value(answer).map_err(|error| unread(error.to_string()))
}

impl SearchActorService {
    pub(crate) async fn follow<Asked>(
        &self,
        ask: impl Fn(Option<Followed>) -> Asked,
    ) -> Result<(), SearchError>
    where
        Asked: Future<Output = Result<SearchChanges, SearchError>>,
    {
        if !self.recovered.load(Ordering::Acquire) {
            let _writer = self.coordination.gate.write().await;
            self.recover_segments(self.load_manifest().await?.as_ref())
                .await?;
            self.recovered.store(true, Ordering::Release);
        }
        loop {
            let current = self.load_manifest().await?;
            let followed = current
                .as_ref()
                .filter(|current| current.manifest.check_analyzer().is_ok())
                .and_then(|current| current.manifest.followed.clone());
            let changes = ask(followed.clone()).await?;
            let complete = changes.complete;
            if !complete && followed.as_ref() == Some(&changes.now) {
                return Err(SearchError::Storage(
                    "the cell's changes: no progress".to_owned(),
                ));
            }
            if followed.as_ref() != Some(&changes.now) {
                self.apply(current, changes).await?;
            }
            if complete {
                break;
            }
        }
        let many = |loaded: LoadedSearchManifest| loaded.manifest.segments.len() > MOST_SEGMENTS;
        if self.load_manifest().await?.is_some_and(many) {
            self.compact(&SearchCompactRequest::default()).await?;
        }
        Ok(())
    }

    async fn apply(
        &self,
        current: Option<LoadedSearchManifest>,
        changes: SearchChanges,
    ) -> Result<(), SearchError> {
        let _writer = self.coordination.gate.write().await;
        let mut next = match &current {
            Some(current) => current.manifest.next_generation(changes.now.through)?,
            None => self.first_manifest(changes.now.through),
        };
        let mut replaced = Vec::new();
        if changes.from_start {
            replaced.extend(next.segments.drain(..).map(|entry| entry.object_path));
            next.tombstones.clear();
            next.analyzer = AnalyzerPin::default();
        }
        next.policy_hash.clone_from(&changes.now.definitions);
        next.followed = Some(changes.now);
        for gone in self.indexed(&next, changes.removed).await? {
            next.record_tombstone(gone.object_type, gone.object_id, gone.version);
        }
        let segment = if changes.documents.is_empty() {
            None
        } else {
            let encoded = SegmentBuilder::build_with_config(
                format!("follow-g{:08}", next.generation),
                next.analyzer.clone(),
                next.embedding.clone(),
                &changes.documents,
                SegmentBuildConfig::default(),
            )?;
            let entry = self.segment_entry(&encoded)?;
            replaced.push(entry.object_path.clone());
            next.segments.push(entry);
            Some(encoded)
        };
        self.recover_segments(current.as_ref()).await?;
        self.stage_segments(&replaced).await?;
        if let Some(segment) = &segment {
            self.publish_segment(segment).await?;
        }
        let stored = self.advance_manifest(current.as_ref(), &next).await?;
        self.recover_segments(Some(&stored)).await
    }

    fn first_manifest(&self, through: u64) -> SearchManifest {
        SearchManifest {
            format: MANIFEST_FORMAT.to_owned(),
            generation: 1,
            parent_manifest_sha256: None,
            org_id: self.scope.org_id.clone(),
            environment_id: self.scope.environment_id.clone(),
            world: MAIN_WORLD.to_owned(),
            frontier_commit_seq: through,
            policy_hash: String::new(),
            analyzer: AnalyzerPin::default(),
            embedding: None,
            segments: Vec::new(),
            tombstones: BTreeMap::new(),
            followed: None,
        }
    }

    async fn indexed(
        &self,
        manifest: &SearchManifest,
        removed: Vec<Removed>,
    ) -> Result<Vec<Removed>, SearchError> {
        if removed.is_empty() {
            return Ok(removed);
        }
        let segments = self.load_segment_headers(manifest).await?;
        let held: BTreeSet<(&str, &str)> = segments
            .iter()
            .flat_map(|segment| &segment.doc_meta.docs)
            .map(|doc| (doc.object_type.as_str(), doc.object_id.as_str()))
            .collect();
        Ok(removed
            .into_iter()
            .filter(|gone| held.contains(&(gone.object_type.as_str(), gone.object_id.as_str())))
            .collect())
    }
}

#[cfg(test)]
mod laws;
