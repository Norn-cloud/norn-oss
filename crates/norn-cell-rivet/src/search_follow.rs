use std::collections::BTreeMap;
use std::future::Future;
use std::ops::Range;
use std::sync::Arc;
use std::sync::PoisonError;
use std::sync::atomic::Ordering;
use std::time::Duration;

use anyhow::Result;
use norn_cell::MAIN_WORLD;
use norn_cell::search::manifest::{
    MANIFEST_FORMAT, SearchManifest, SegmentManifestEntry, composed_key,
};
use norn_cell::search::{
    AnalyzerPin, Followed, Removed, SealedSegment, SearchChanges, SearchError, SearchSnapshot,
};
use rivetkit::{Action, Ctx, Handler};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::actor::CellActor;
use crate::home::Standing;
use crate::search_actor::{LoadedSearchManifest, SearchActorService};

const QUERY_WAITS: Duration = Duration::from_secs(2);
const SEGMENTS_TOGETHER: usize = 8;
const MOST_DELETIONS: usize = 4_096;
const MOST_MERGED_BYTES: u64 = 33_554_432;

#[derive(Debug, Serialize, Deserialize)]
#[doc = "`pub struct ReadSearchChanges`"]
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
        let standing = self.standing().await;
        let Standing::Main(main) = standing.as_ref() else {
            anyhow::bail!("the cell does not answer as main");
        };
        self.search_changes(&ctx, main, action.followed).await
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Behind {
    StillCatchingUp,
    Failed,
}

#[derive(Debug, Default)]
pub(crate) struct Turns {
    pub(crate) follow: Arc<Mutex<()>>,
    merge: Arc<Mutex<()>>,
    behind: Arc<Trouble>,
    unmerged: Arc<Trouble>,
    fill: Arc<Mutex<()>>,
    unfilled: Arc<Trouble>,
}

#[derive(Debug, Default)]
struct Trouble(std::sync::Mutex<Option<String>>);

impl Trouble {
    fn note(&self, what: &str, failure: Option<&SearchError>) {
        let line = failure.map(|error| format!("{what}: {error}"));
        let mut last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let changed = *last != line;
        last.clone_from(&line);
        drop(last);
        let line = line.as_deref().unwrap_or_default();
        if let Some(line) = crate::ignored_rule::at_open(changed && failure.is_some(), line) {
            tracing::warn!("{line}");
        }
    }
}

impl Turns {
    pub(crate) async fn caught_up(&self, service: &Arc<SearchActorService>) -> Result<(), Behind> {
        let follow = async {
            let turn = Arc::clone(&self.follow).lock_owned().await;
            let (service, behind) = (Arc::clone(service), Arc::clone(&self.behind));
            tokio::spawn(async move {
                let _turn = turn;
                let ask = |followed| ask_cell(&service, followed);
                let followed = service.follow(ask).await;
                behind.note("the search index is behind", followed.as_ref().err());
                followed
            })
            .await
        };
        match tokio::time::timeout(QUERY_WAITS, follow).await {
            Ok(Ok(Ok(()))) => Ok(()),
            Err(_) | Ok(Ok(Err(SearchError::SnapshotMoved))) => Err(Behind::StillCatchingUp),
            Ok(Ok(Err(_)) | Err(_)) => Err(Behind::Failed),
        }
    }

    pub(crate) fn merge_later(&self, service: &Arc<SearchActorService>) {
        let Ok(turn) = Arc::clone(&self.merge).try_lock_owned() else {
            return;
        };
        let (service, follow) = (Arc::clone(service), Arc::clone(&self.follow));
        let unmerged = Arc::clone(&self.unmerged);
        tokio::spawn(async move {
            let _turn = turn;
            let merged = service.merge_small(&follow).await;
            unmerged.note("small search segments stay unmerged", merged.as_ref().err());
        });
    }

    pub(crate) fn fill_later(&self, service: &Arc<SearchActorService>) {
        let Ok(turn) = Arc::clone(&self.fill).try_lock_owned() else {
            return;
        };
        let (service, unfilled) = (Arc::clone(service), Arc::clone(&self.unfilled));
        tokio::spawn(async move {
            let _turn = turn;
            let filled = service.fill_meanings().await;
            unfilled.note("search by meaning is behind", filled.as_ref().err());
        });
    }
}

fn position(manifest: &SearchManifest) -> Option<Followed> {
    let held = manifest.segments.iter().fold(0_usize, |held, entry| {
        held.saturating_add(usize::try_from(entry.doc_count).unwrap_or(usize::MAX))
    });
    let deletions = manifest.tombstones.len();
    let crowded = deletions > MOST_DELETIONS && deletions > held.saturating_sub(deletions);
    let usable = manifest.check_analyzer().is_ok() && !crowded;
    manifest.followed.clone().filter(|_| usable)
}

pub(crate) fn whole(manifest: &SearchManifest) -> Result<(), SearchError> {
    let unfinished = |followed: &Followed| !followed.is_finished();
    if manifest.followed.as_ref().is_some_and(unfinished) {
        return Err(SearchError::SnapshotMoved);
    }
    Ok(())
}

fn segment_name(kind: &str, generation: u64, parent: Option<&str>) -> String {
    let parent = parent.and_then(|hash| hash.get(..16)).unwrap_or("first");
    format!("{kind}-g{generation:08}-{parent}")
}

fn merged_next(sizes: &[u64]) -> Option<Range<usize>> {
    let (mut run, mut bytes) = (sizes.len()..sizes.len(), 0_u64);
    for (place, size) in sizes.iter().enumerate().rev() {
        let with = bytes.saturating_add(*size);
        let larger = *size > bytes.saturating_mul(2) || with > MOST_MERGED_BYTES;
        if !run.is_empty() && larger {
            if run.len() >= SEGMENTS_TOGETHER {
                break;
            }
            (run, bytes) = (place..place.saturating_add(1), *size);
        } else {
            (run.start, bytes) = (place, with);
        }
    }
    (run.len() >= SEGMENTS_TOGETHER).then_some(run)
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
        let mut start_over = self.damaged.load(Ordering::Acquire);
        if !self.recovered.load(Ordering::Acquire) {
            let _writer = self.coordination.gate.write().await;
            let current = self.load_manifest().await?;
            self.recover_segments(current.as_ref()).await?;
            let readable = current
                .as_ref()
                .filter(|current| current.manifest.check_analyzer().is_ok());
            if let Some(current) = readable {
                let opened = SearchSnapshot::open(self, &current.manifest).await;
                start_over = start_over || opened.is_err();
            }
            self.recovered.store(!start_over, Ordering::Release);
        }
        let (mut goal, mut rebuilt) = (None, false);
        loop {
            let current = self.load_manifest().await?;
            let followed = current
                .as_ref()
                .filter(|_| !start_over)
                .and_then(|current| position(&current.manifest));
            let listing = followed.as_ref().is_none_or(|it| it.listed_to.is_some());
            let changes = ask(followed.clone()).await?;
            let now = changes.now.clone();
            let fixed = goal.filter(|_| !listing && !changes.from_start);
            let reached = fixed.unwrap_or(now.head);
            goal = Some(reached);
            let rebuilt_again = changes.from_start && std::mem::replace(&mut rebuilt, true);
            let moved = followed.as_ref() != Some(&now);
            if moved {
                self.apply(current, changes).await?;
                if start_over {
                    self.damaged.store(false, Ordering::Release);
                }
                start_over = false;
                self.recovered.store(true, Ordering::Release);
            }
            if rebuilt_again || (now.listed_to.is_none() && now.through >= reached) {
                return Ok(());
            }
            if !moved {
                return Err(SearchError::Storage(
                    "the cell's changes: no progress".to_owned(),
                ));
            }
        }
    }

    pub(crate) async fn merge_small(&self, follow: &Mutex<()>) -> Result<(), SearchError> {
        let Some(seen) = self.load_manifest().await? else {
            return Ok(());
        };
        let followed = seen.manifest.followed.is_some() && whole(&seen.manifest).is_ok();
        let mut part = seen.manifest;
        let sizes: Vec<u64> = part.segments.iter().map(|it| it.total_bytes).collect();
        let Some(run) = merged_next(&sizes).filter(|_| followed) else {
            return Ok(());
        };
        let small: Vec<SegmentManifestEntry> = part.segments.drain(run).collect();
        part.segments.clone_from(&small);
        let documents = SearchSnapshot::open(self, &part)
            .await?
            .live_documents(self)
            .await?;
        let merged = if documents.is_empty() {
            None
        } else {
            Some(SealedSegment::rebuild(
                &segment_name("merge", part.generation, Some(&seen.sha256)),
                &part.analyzer,
                part.embedding.as_ref(),
                &documents,
            )?)
        };
        let _following = follow.lock().await;
        let _writer = self.coordination.gate.write().await;
        let Some(current) = self.load_manifest().await? else {
            return Ok(());
        };
        let mut next = current
            .manifest
            .next_generation(current.manifest.frontier_commit_seq)?;
        let Some(from) = next
            .segments
            .windows(small.len())
            .position(|segments| segments == small)
        else {
            return Ok(());
        };
        let entry = merged
            .as_ref()
            .map(|merged| self.segment_entry(merged))
            .transpose()?;
        let replaced: Vec<String> = small
            .iter()
            .chain(&entry)
            .map(|entry| entry.object_path.clone())
            .collect();
        next.segments
            .splice(from..from.saturating_add(small.len()), entry);
        self.recover_segments(Some(&current)).await?;
        self.stage_segments(&replaced).await?;
        if let Some(merged) = &merged {
            self.publish_segment(merged).await?;
        }
        let stored = self.advance_manifest(Some(&current), &next).await?;
        self.recover_segments(Some(&stored)).await
    }

    async fn apply(
        &self,
        current: Option<LoadedSearchManifest>,
        changes: SearchChanges,
    ) -> Result<(), SearchError> {
        let _writer = self.coordination.gate.write().await;
        let read =
            |loaded: &Option<LoadedSearchManifest>| loaded.as_ref().map(|it| it.sha256.clone());
        if read(&self.load_manifest().await?) != read(&current) {
            return Err(SearchError::SnapshotMoved);
        }
        let mut next = match &current {
            Some(current) => current.manifest.next_generation(changes.now.through)?,
            None => self.first_manifest(changes.now.through),
        };
        let mut replaced = Vec::new();
        if changes.from_start {
            replaced.extend(next.segments.drain(..).map(|entry| entry.object_path));
            next.tombstones.clear();
            next.analyzer = AnalyzerPin::default();
            if current.is_some() {
                next.rebuilds = next.rebuilds.saturating_add(1);
            }
        }
        next.policy_hash.clone_from(&changes.now.definitions);
        next.followed = Some(changes.now);
        for gone in self.indexed(&next, changes.removed).await? {
            next.record_tombstone(gone.object_type, gone.object_id, gone.version);
        }
        let segment = if changes.documents.is_empty() {
            None
        } else {
            let encoded = SealedSegment::build(
                &segment_name(
                    "follow",
                    next.generation,
                    next.parent_manifest_sha256.as_deref(),
                ),
                &next.analyzer,
                next.embedding.as_ref(),
                &changes.documents,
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
            rebuilds: 0,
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
        let held = SearchSnapshot::open(self, manifest).await?.live_records();
        Ok(removed
            .into_iter()
            .filter(|gone| held.contains_key(&composed_key(&gone.object_type, &gone.object_id)))
            .collect())
    }
}

#[cfg(test)]
mod laws;
