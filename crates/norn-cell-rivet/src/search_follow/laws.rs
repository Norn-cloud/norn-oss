use std::collections::BTreeSet;
use std::sync::{MutexGuard, PoisonError};

use anyhow::{Context as _, ensure};
use norn_api::scope::CellScope;
use norn_cell::search::{Listed, SearchDocument, SearchMode, SearchQuery, SegmentHost as _};

use super::*;
use crate::access::SearchPass;
use crate::blob_store::{
    BlobError, DisaggregatedBlobStore, InMemoryBlobStore, ObjectVersion, StorageScope,
};
use crate::search_actor::{SEARCH_DEFAULT_CACHE_BYTES, SearchCompactRequest, without_records};

const KIND: &str = "shelf.Note";
const PAGE: usize = 2;

#[derive(Debug, Default)]
struct Calls {
    made: usize,
    last: usize,
    kept: BTreeSet<String>,
}

#[derive(Debug, Default)]
struct Dying {
    store: InMemoryBlobStore,
    calls: std::sync::Mutex<Calls>,
}

impl Dying {
    fn calls(&self) -> MutexGuard<'_, Calls> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn live(&self, last: usize) {
        let mut calls = self.calls();
        (calls.made, calls.last) = (0, last);
    }

    fn call(&self) -> Result<(), BlobError> {
        let mut calls = self.calls();
        calls.made = calls.made.saturating_add(1);
        if calls.made > calls.last {
            return Err(BlobError::Internal("the runner is gone".to_owned()));
        }
        Ok(())
    }
}

#[async_trait::async_trait]
impl DisaggregatedBlobStore for Dying {
    fn storage_scope(&self, _prefix: &str) -> Arc<StorageScope> {
        Arc::default()
    }

    async fn put_create(&self, key: &str, bytes: Vec<u8>) -> Result<ObjectVersion, BlobError> {
        self.call()?;
        let stored = self.store.put_create(key, bytes).await?;
        self.calls().kept.insert(key.to_owned());
        self.call()?;
        Ok(stored)
    }

    async fn put_cas(
        &self,
        key: &str,
        expected: Option<&ObjectVersion>,
        bytes: Vec<u8>,
    ) -> Result<ObjectVersion, BlobError> {
        self.call()?;
        let stored = self.store.put_cas(key, expected, bytes).await?;
        self.calls().kept.insert(key.to_owned());
        self.call()?;
        Ok(stored)
    }

    async fn get(&self, key: &str) -> Result<(Vec<u8>, ObjectVersion), BlobError> {
        self.call()?;
        self.store.get(key).await
    }

    async fn get_range(&self, key: &str, start: u64, end: u64) -> Result<Vec<u8>, BlobError> {
        self.call()?;
        self.store.get_range(key, start, end).await
    }

    async fn len(&self, key: &str) -> Result<u64, BlobError> {
        self.call()?;
        self.store.len(key).await
    }

    async fn delete(&self, key: &str) -> Result<bool, BlobError> {
        self.call()?;
        let gone = self.store.delete(key).await?;
        self.calls().kept.remove(key);
        self.call()?;
        Ok(gone)
    }
}

fn decomposed(name: &str) -> String {
    name.replacen('n', "n\u{303}", 1)
}

#[derive(Clone, Copy, Debug)]
enum Save {
    Put(u8),
    Delete(u8),
    NewDefinitions,
    Restore(usize),
}

#[derive(Clone, Default)]
struct ModelCell {
    written: Vec<(u8, u64, bool, u64)>,
    definitions: u64,
    made: u64,
    together: usize,
}

impl ModelCell {
    fn save(&mut self, save: Save) {
        let version = |record: u8| {
            let earlier = self.written.iter().filter(|(of, ..)| *of == record);
            u64::try_from(earlier.count()).map_or(u64::MAX, |count| count.saturating_add(1))
        };
        self.made = self.made.saturating_add(1);
        let made = self.made;
        match save {
            Save::Put(record) => self.written.push((record, version(record), true, made)),
            Save::Delete(record) => self.written.push((record, version(record), false, made)),
            Save::NewDefinitions => self.definitions = self.definitions.saturating_add(1),
            Save::Restore(lost) => {
                let kept = self.written.len().saturating_sub(lost);
                self.written.truncate(kept);
            }
        }
    }

    fn held(&self) -> BTreeMap<String, (u64, String)> {
        let mut held = BTreeMap::new();
        for (record, version, there, made) in &self.written {
            if *there {
                held.insert(format!("n{record}"), (*version, format!("text {made}")));
            } else {
                held.remove(&format!("n{record}"));
            }
        }
        held
    }

    fn receipt(&self, at: u64) -> String {
        let place = usize::try_from(at).ok().and_then(|at| at.checked_sub(1));
        place
            .and_then(|place| self.written.get(place))
            .map_or_else(String::new, |(.., made)| made.to_string())
    }

    fn changes(&self, followed: Option<&Followed>) -> SearchChanges {
        let saved = u64::try_from(self.written.len()).unwrap_or(u64::MAX);
        let definitions = self.definitions.to_string();
        let known = followed.filter(|known| {
            known.definitions == definitions
                && known.head <= saved
                && self.receipt(known.head) == known.receipt
        });
        let held = self.held();
        let (through, listed_to, touched): (u64, _, Vec<String>) = match known {
            Some(known) if known.listed_to.is_none() => {
                let together = self.together.max(1);
                let most = u64::try_from(together).unwrap_or(u64::MAX);
                let next = known.through.saturating_add(most).min(saved);
                let skipped = usize::try_from(known.through).unwrap_or(usize::MAX);
                let touched = self.written.iter().skip(skipped).take(together);
                let touched = touched.map(|(record, ..)| format!("n{record}"));
                (next, None, touched.collect())
            }
            _ => {
                let from = known.and_then(|known| known.listed_to.as_ref());
                let last = held.keys().next_back().cloned().unwrap_or_default();
                let until = from.map_or(last, |from| from.until.clone());
                let asked =
                    |name: &&String| **name <= until && from.is_none_or(|from| **name > from.after);
                let page: Vec<String> = held.keys().filter(asked).take(PAGE).cloned().collect();
                let more = held.keys().filter(asked).count() > PAGE;
                let last = page.last().filter(|_| more);
                let listed_to = last.map(|last| Listed {
                    root: KIND.to_owned(),
                    after: last.clone(),
                    until: until.clone(),
                });
                (known.map_or(saved, |known| known.through), listed_to, page)
            }
        };
        let mut changes = SearchChanges {
            from_start: known.is_none(),
            complete: through == saved && listed_to.is_none(),
            now: Followed {
                through,
                head: saved,
                receipt: self.receipt(saved),
                definitions,
                rows_of_next: 0,
                listed_to,
            },
            documents: Vec::new(),
            removed: Vec::new(),
        };
        for name in touched {
            let Some((version, text)) = held.get(&name) else {
                let last = self
                    .written
                    .iter()
                    .rfind(|(record, ..)| format!("n{record}") == name);
                changes.removed.push(Removed {
                    object_type: KIND.to_owned(),
                    version: last.map_or(0, |(_, version, ..)| *version),
                    object_id: decomposed(&name),
                });
                continue;
            };
            let doc_id = u32::try_from(changes.documents.len()).unwrap_or(u32::MAX);
            let fields = BTreeMap::from([("title".to_owned(), text.clone())]);
            changes.documents.push(SearchDocument {
                doc_id,
                object_type: KIND.to_owned(),
                object_id: decomposed(&name),
                version: *version,
                commit_seq: through,
                text_fields: fields.clone(),
                filter_fields: fields,
                embedding: None,
            });
        }
        changes
    }
}

fn service(store: &Arc<Dying>) -> Result<SearchActorService> {
    remembering(store, SEARCH_DEFAULT_CACHE_BYTES)
}

fn remembering(store: &Arc<Dying>, bytes: u64) -> Result<SearchActorService> {
    let scope = CellScope {
        org_id: "example".to_owned(),
        environment_id: "dev".to_owned(),
    };
    let store: Arc<dyn DisaggregatedBlobStore> = Arc::<Dying>::clone(store);
    Ok(SearchActorService::new(store, scope, bytes)?)
}

async fn live_documents(
    service: &SearchActorService,
    manifest: &SearchManifest,
) -> Result<Vec<SearchDocument>, SearchError> {
    SearchSnapshot::open(service, manifest)
        .await?
        .live_documents(service)
        .await
}

async fn follow(store: &Arc<Dying>, cell: &ModelCell, last: usize) -> Result<()> {
    store.live(last);
    let ask = |followed: Option<Followed>| {
        std::future::ready(Ok::<_, SearchError>(cell.changes(followed.as_ref())))
    };
    let service = service(store)?;
    service.follow(ask).await?;
    let before = names(service.load_manifest().await?.as_ref());
    service.merge_small(&Mutex::default()).await?;
    let after = service.load_manifest().await?;
    let last = names(after.as_ref()).pop();
    let (Some(after), Some(merged)) = (after, last.filter(|last| !before.contains(last))) else {
        return Ok(());
    };
    let segments = &after.manifest.segments;
    let place = segments.len().saturating_sub(1);
    let live = SearchSnapshot::open(&service, &after.manifest)
        .await?
        .live_records();
    let live = live.values().filter(|live| live.segment_idx == place);
    let stored = segments.last().map_or(0, |last| last.doc_count);
    ensure!(
        u32::try_from(live.count()) == Ok(stored),
        "{merged} holds more than live records"
    );
    Ok(())
}

fn names(loaded: Option<&LoadedSearchManifest>) -> Vec<String> {
    let segments = loaded
        .into_iter()
        .flat_map(|loaded| &loaded.manifest.segments);
    segments.map(|entry| entry.segment_id.clone()).collect()
}

async fn holds_exactly(store: &Arc<Dying>, cell: &ModelCell) -> Result<()> {
    store.live(usize::MAX);
    let service = service(store)?;
    let stored = service.load_manifest().await?.context("no manifest")?;
    let held = stored.manifest.segments.len();
    ensure!(
        held < SEGMENTS_TOGETHER.saturating_mul(2),
        "{held} segments stay"
    );
    let found: BTreeMap<String, (u64, String)> = live_documents(&service, &stored.manifest)
        .await?
        .into_iter()
        .map(|document| {
            let text = document.text_fields.into_values().collect();
            let name = document.object_id.replacen('ñ', "n", 1);
            (name, (document.version, text))
        })
        .collect();
    ensure!(
        found == cell.held(),
        "the index holds {found:?}, the cell {:?}",
        cell.held()
    );
    let mut wanted: BTreeSet<String> = stored
        .manifest
        .segments
        .iter()
        .map(|entry| entry.object_path.clone())
        .collect();
    wanted.insert(service.manifest_key());
    let kept = store.calls().kept.clone();
    ensure!(kept == wanted, "kept {kept:?} instead of {wanted:?}");
    Ok(())
}

async fn every_stop(before: &[Save], after: &[Save], later: &[Save]) -> Result<usize> {
    for last in 0_usize.. {
        let (store, mut cell) = (Arc::new(Dying::default()), ModelCell::default());
        for save in before {
            cell.save(*save);
        }
        follow(&store, &cell, usize::MAX).await?;
        for save in after {
            cell.save(*save);
        }
        let stopped = follow(&store, &cell, last).await.is_err();
        for save in later {
            cell.save(*save);
        }
        let place =
            || format!("{before:?}, then {after:?} stopped after {last} calls, then {later:?}");
        follow(&store, &cell, usize::MAX)
            .await
            .with_context(place)?;
        holds_exactly(&store, &cell).await.with_context(place)?;
        if !stopped {
            return Ok(last);
        }
    }
    Ok(0)
}

type Plan = (Vec<Save>, Vec<Save>);

fn stop_everywhere(stops: &mut usize, (before, after): &Plan, later: &[Save]) -> Result<()> {
    *stops = stops.saturating_add(now(every_stop(before, after, later))?);
    Ok(())
}

fn enough(stops: usize) -> Result<()> {
    ensure!(stops > 500, "only {stops} stops");
    Ok(())
}

fn short_plans() -> Vec<Plan> {
    let saves = [
        Save::Put(0),
        Save::Put(1),
        Save::Put(2),
        Save::Delete(0),
        Save::NewDefinitions,
        Save::Restore(1),
    ];
    let pairs = saves
        .into_iter()
        .flat_map(|one| saves.map(|two| [one, two]));
    let start = [Save::Put(0), Save::Put(1)];
    pairs
        .flat_map(|pair| [(Vec::new(), pair.to_vec()), (start.to_vec(), pair.to_vec())])
        .collect()
}

#[test]
fn an_index_stopped_at_any_call_follows_its_cell_after_another_save() -> Result<()> {
    let mut stops = 0_usize;
    crate::check_oracle(short_plans(), |plan| {
        stop_everywhere(&mut stops, &plan, &[Save::Put(1)])
    })?;
    enough(stops)
}

#[test]
fn an_index_stopped_at_any_call_follows_its_cell_after_new_definitions() -> Result<()> {
    let mut stops = 0_usize;
    crate::check_oracle(short_plans(), |plan| {
        stop_everywhere(&mut stops, &plan, &[Save::NewDefinitions])
    })?;
    enough(stops)
}

#[test]
fn an_index_stopped_at_any_call_follows_its_cell_after_a_restore() -> Result<()> {
    let mut stops = 0_usize;
    crate::check_oracle(short_plans(), |plan| {
        stop_everywhere(&mut stops, &plan, &[Save::Restore(1), Save::Put(2)])
    })?;
    enough(stops)
}

#[test]
fn an_index_stopped_while_its_files_are_merged_follows_its_cell_again() -> Result<()> {
    let many = |from: u8, to: u8| (from..to).map(|record| Save::Put(record % 5));
    let distinct = (20..29).map(Save::Put);
    let fewer = [Save::Delete(20)]
        .into_iter()
        .chain((30..39).map(Save::Put));
    let remade = many(20, 24).chain([Save::NewDefinitions]);
    let restored = [Save::Restore(6)].into_iter().chain(many(1, 9));
    let lost = [
        Save::Delete(0),
        Save::Restore(3),
        Save::Put(1),
        Save::Put(2),
    ];
    let plans = vec![
        (many(0, 9).collect(), many(9, 19).collect()),
        (vec![Save::Put(0)], distinct.clone().collect()),
        (distinct.collect(), fewer.collect()),
        (many(0, 20).collect(), remade.collect()),
        (many(0, 20).collect(), restored.collect()),
        (many(0, 4).collect(), lost.to_vec()),
    ];
    let mut stops = 0_usize;
    crate::check_oracle(plans, |plan| stop_everywhere(&mut stops, &plan, &[]))?;
    enough(stops)
}

#[test]
fn a_search_waits_for_its_cell_instead_of_answering_early() -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    crate::check_oracle([false, true], |busy| {
        runtime.block_on(async {
            let service = Arc::new(service(&Arc::default())?);
            let turns = Turns::default();
            let turn = Arc::clone(&turns.follow).lock_owned().await;
            if !busy {
                drop(turn);
            }
            let wanted = if busy {
                Behind::StillCatchingUp
            } else {
                Behind::Failed
            };
            let found = turns.caught_up(&service).await;
            ensure!(found == Err(wanted), "{found:?} instead of {wanted:?}");
            anyhow::Ok(())
        })
    })
}

fn now<T>(work: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(work)
}

fn filled(records: std::ops::Range<u8>) -> ModelCell {
    let mut cell = ModelCell::default();
    for record in records {
        cell.save(Save::Put(record));
    }
    cell
}

#[test]
fn a_compaction_stopped_while_the_cell_is_asked_loses_nothing() -> Result<()> {
    crate::check_oracle([false, true], |named| {
        now(async {
            for last in 0_usize.. {
                let (store, mut cell) = (Arc::new(Dying::default()), filled(10..16));
                follow(&store, &cell, usize::MAX).await?;
                cell.save(Save::Put(1));
                let service = service(&store)?;
                let loaded = service.load_manifest().await?.context("no manifest")?;
                let next = loaded.manifest.generation.saturating_add(2);
                let request = SearchCompactRequest {
                    compacted_segment_id: named.then(|| format!("follow-g{next:08}")),
                    ..SearchCompactRequest::default()
                };
                let compacted = std::cell::Cell::new(false);
                let ask = |followed: Option<Followed>| {
                    let changes = cell.changes(followed.as_ref());
                    let (service, store, request) = (&service, &store, &request);
                    let compacted = &compacted;
                    async move {
                        store.live(last);
                        compacted.set(service.compact(request).await.is_ok());
                        store.live(usize::MAX);
                        Ok::<_, SearchError>(changes)
                    }
                };
                let _moved = service.follow(ask).await;
                let place = || format!("stopped after {last} calls");
                follow(&store, &cell, usize::MAX)
                    .await
                    .with_context(place)?;
                holds_exactly(&store, &cell).await.with_context(place)?;
                if compacted.get() {
                    return Ok(());
                }
            }
            anyhow::Ok(())
        })
    })
}

#[test]
fn a_merge_never_undoes_a_rebuild() -> Result<()> {
    crate::check_oracle([Save::NewDefinitions, Save::Restore(5)], |change| {
        now(async {
            let (store, mut cell) = (Arc::new(Dying::default()), filled(10..30));
            store.live(usize::MAX);
            let service = service(&store)?;
            let asks = |cell: ModelCell| {
                move |followed: Option<Followed>| {
                    std::future::ready(Ok::<_, SearchError>(cell.changes(followed.as_ref())))
                }
            };
            service.follow(asks(cell.clone())).await?;
            cell.save(change);
            for record in 15..25 {
                cell.save(Save::Put(record));
            }
            let following = Mutex::default();
            let turn = following.lock().await;
            let rebuild = async {
                let followed = service.follow(asks(cell.clone())).await;
                drop(turn);
                followed
            };
            let merge = service.merge_small(&following);
            tokio::try_join!(merge, rebuild)?;
            follow(&store, &cell, usize::MAX).await?;
            holds_exactly(&store, &cell).await
        })
    })
}

#[test]
fn a_search_reads_nothing_unfinished_and_the_manifest_names_no_record() -> Result<()> {
    crate::check_oracle(2..16_usize, |pages| {
        now(async {
            let store = Arc::new(Dying::default());
            store.live(usize::MAX);
            let service = service(&store)?;
            let cell = std::cell::RefCell::new(filled(10..30));
            let answers = std::cell::Cell::new(0_usize);
            let ask = |followed: Option<Followed>| {
                answers.set(answers.get().saturating_add(1));
                let gone = SearchError::Storage("the cell is gone".to_owned());
                let changes = cell.borrow().changes(followed.as_ref());
                cell.borrow_mut().save(Save::Put(10));
                std::future::ready((answers.get() < pages).then_some(changes).ok_or(gone))
            };
            ensure!(service.follow(ask).await.is_err(), "the index is finished");
            let query = SearchQuery {
                mode: SearchMode::Bm25Wand,
                text: Some("text".to_owned()),
                vector: None,
                substring: None,
                filters: Vec::new(),
                top_k: 10,
                include_snippets: false,
                fix_typos: false,
            };
            let headers = http::HeaderMap::new();
            let answer = service.governed_query(&query, None, &headers, SearchPass::unnamed());
            ensure!(
                matches!(answer.await, Err(SearchError::SnapshotMoved)),
                "a search read an unfinished index"
            );
            let mut stored = service.load_manifest().await?.context("no manifest")?;
            stored.manifest.record_tombstone(KIND, "n10", u64::MAX);
            let shown = serde_json::to_string(&without_records(stored.manifest))?;
            ensure!(
                !(10..30).any(|record| shown.contains(&format!("\"n{record}\""))),
                "the manifest names a record: {shown}"
            );
            anyhow::Ok(())
        })
    })
}

#[test]
fn an_index_under_older_word_rules_is_refused_and_written_again() -> Result<()> {
    crate::check_oracle([false, true], |compacts| {
        now(async {
            let cell = filled(10..16);
            let ask = |followed: Option<Followed>| {
                std::future::ready(Ok::<_, SearchError>(cell.changes(followed.as_ref())))
            };
            let source = Arc::new(Dying::default());
            source.live(usize::MAX);
            let current = service(&source)?;
            current.follow(ask).await?;
            let current_index = current.load_manifest().await?.context("no manifest")?;
            let documents = live_documents(&current, &current_index.manifest).await?;

            let store = Arc::new(Dying::default());
            store.live(usize::MAX);
            let service = service(&store)?;
            let older = AnalyzerPin {
                name: "unicode_alnum_lower".to_owned(),
                version: 1,
            };
            let sealed = SealedSegment::build("older", &older, None, &documents)?;
            let manifest = SearchManifest {
                analyzer: older,
                segments: vec![service.segment_entry(&sealed)?],
                followed: current_index.manifest.followed.clone(),
                ..service.first_manifest(current_index.manifest.frontier_commit_seq)
            };
            service.publish_segment(&sealed).await?;
            let _stored = service.advance_manifest(None, &manifest).await?;
            let refused = async || {
                let query = SearchQuery {
                    mode: SearchMode::Bm25Wand,
                    text: Some("text".to_owned()),
                    vector: None,
                    substring: None,
                    filters: Vec::new(),
                    top_k: 1,
                    include_snippets: false,
                    fix_typos: false,
                };
                let headers = http::HeaderMap::new();
                let answer = service.governed_query(&query, None, &headers, SearchPass::unnamed());
                matches!(answer.await, Err(SearchError::PinMismatch(_)))
            };
            ensure!(refused().await, "a search read older word rules");
            if compacts {
                let _compacted = service.compact(&SearchCompactRequest::default()).await?;
            } else {
                service.follow(ask).await?;
            }
            ensure!(!refused().await, "the index kept its older word rules");
            let stored = service.load_manifest().await?.context("no manifest")?;
            let _readable = live_documents(&service, &stored.manifest).await?;
            holds_exactly(&store, &cell).await
        })
    })
}

#[test]
fn following_ends_although_saves_go_on_and_catches_up_with_slower_ones() -> Result<()> {
    let cases = [0, 9].map(|held| [(held, PAGE + 1), (held, 2 * PAGE + 1)]);
    crate::check_oracle(cases.into_iter().flatten(), |(held, together)| {
        now(async {
            let store = Arc::new(Dying::default());
            store.live(usize::MAX);
            let service = service(&store)?;
            let cell = std::cell::RefCell::new(ModelCell {
                together,
                ..filled(10..10 + held)
            });
            let next = std::cell::Cell::new(50_u8);
            let ask = |followed: Option<Followed>| {
                let changes = cell.borrow().changes(followed.as_ref());
                for _ in 0..=PAGE {
                    cell.borrow_mut().save(Save::Put(next.get()));
                    next.set(next.get().saturating_add(1));
                }
                let endless = SearchError::Storage("the cell is asked for ever".to_owned());
                std::future::ready((next.get() < 200).then_some(changes).ok_or(endless))
            };
            let mut finished = false;
            for _turn in 0..5 {
                service.follow(ask).await?;
                let stored = service.load_manifest().await?.context("no manifest")?;
                finished = finished || whole(&stored.manifest).is_ok();
            }
            ensure!(
                finished == (held == 0 || together > PAGE + 1),
                "finished: {finished}"
            );
            let cell = cell.take();
            follow(&store, &cell, usize::MAX).await?;
            holds_exactly(&store, &cell).await
        })
    })
}

#[test]
fn following_ends_although_every_answer_starts_a_rebuild() -> Result<()> {
    crate::check_oracle([Save::NewDefinitions, Save::Restore(1)], |change| {
        now(async {
            let store = Arc::new(Dying::default());
            store.live(usize::MAX);
            let service = service(&store)?;
            let cell = std::cell::RefCell::new(filled(10..30));
            let answers = std::cell::Cell::new(0_usize);
            let ask = |followed: Option<Followed>| {
                answers.set(answers.get().saturating_add(1));
                let changes = cell.borrow().changes(followed.as_ref());
                cell.borrow_mut().save(change);
                let endless = SearchError::Storage("the cell is asked for ever".to_owned());
                std::future::ready((answers.get() < 10).then_some(changes).ok_or(endless))
            };
            service.follow(ask).await?;
            let stored = service.load_manifest().await?.context("no manifest")?;
            ensure!(whole(&stored.manifest).is_err(), "the index is finished");
            let cell = cell.take();
            follow(&store, &cell, usize::MAX).await?;
            holds_exactly(&store, &cell).await
        })
    })
}

#[test]
fn a_file_that_a_rebuild_replaced_is_no_damage() -> Result<()> {
    crate::check_oracle([Save::NewDefinitions, Save::Restore(3)], |change| {
        now(async {
            let (store, mut cell) = (Arc::new(Dying::default()), filled(10..16));
            follow(&store, &cell, usize::MAX).await?;
            let service = service(&store)?;
            let asks = |cell: ModelCell| {
                move |followed: Option<Followed>| {
                    std::future::ready(Ok::<_, SearchError>(cell.changes(followed.as_ref())))
                }
            };
            service.follow(asks(cell.clone())).await?;
            let old = service.load_manifest().await?.context("no manifest")?;
            cell.save(change);
            cell.save(Save::Put(20));
            service.follow(asks(cell.clone())).await?;
            for entry in &old.manifest.segments {
                let read = service.read(&entry.object_path, "", 0..1).await;
                ensure!(read.is_err(), "the replaced files are still there");
            }
            let before = service.load_manifest().await?.map(|loaded| loaded.sha256);
            service.follow(asks(cell.clone())).await?;
            let after = service.load_manifest().await?.map(|loaded| loaded.sha256);
            ensure!(before == after, "the index was rebuilt for a replaced file");
            holds_exactly(&store, &cell).await
        })
    })
}

#[derive(Clone, Copy, Debug)]
enum Damage {
    Changed,
    Cut,
    Lost,
}

#[test]
fn a_damaged_file_is_replaced_once_a_reader_finds_it() -> Result<()> {
    let kinds = [Damage::Changed, Damage::Cut, Damage::Lost];
    let cases = kinds.map(|damage| {
        [(false, false), (false, true), (true, false), (true, true)]
            .map(|(unanswered, warm)| (damage, unanswered, warm))
    });
    crate::check_oracle(cases.into_iter().flatten(), |(damage, unanswered, warm)| {
        now(async {
            let (store, cell) = (Arc::new(Dying::default()), filled(10..16));
            follow(&store, &cell, usize::MAX).await?;
            let bytes = if warm { SEARCH_DEFAULT_CACHE_BYTES } else { 0 };
            let mut service = remembering(&store, bytes)?;
            let ask = |followed: Option<Followed>| {
                std::future::ready(Ok::<_, SearchError>(cell.changes(followed.as_ref())))
            };
            service.follow(ask).await?;
            let loaded = service.load_manifest().await?.context("no manifest")?;
            for entry in &loaded.manifest.segments {
                let (mut bytes, version) = store.store.get(&entry.object_path).await?;
                let header = usize::try_from(entry.header_len)?.saturating_add(8);
                match damage {
                    Damage::Changed => bytes.iter_mut().skip(header).for_each(|byte| *byte ^= 1),
                    Damage::Cut => bytes.truncate(header),
                    Damage::Lost => {
                        let _was_there = store.store.delete(&entry.object_path).await?;
                        continue;
                    }
                }
                let put = store
                    .store
                    .put_cas(&entry.object_path, Some(&version), bytes);
                let _damaged = put.await?;
            }
            let read = live_documents(&service, &loaded.manifest).await;
            ensure!(read.is_ok() == warm, "read from memory: {warm}");
            if warm {
                service = remembering(&store, bytes)?;
            }
            if unanswered {
                let gone = |_followed| {
                    let gone = SearchError::Storage("the cell is gone".to_owned());
                    std::future::ready(Err::<SearchChanges, _>(gone))
                };
                ensure!(
                    service.follow(gone).await.is_err(),
                    "followed without a cell"
                );
            }
            service.follow(ask).await?;
            holds_exactly(&store, &cell).await?;
            let before = service.load_manifest().await?.map(|loaded| loaded.sha256);
            service.follow(ask).await?;
            let after = service.load_manifest().await?.map(|loaded| loaded.sha256);
            ensure!(before == after, "the index was rebuilt twice");
            anyhow::Ok(())
        })
    })
}

#[test]
fn merges_stay_small_and_leave_few_files() -> Result<()> {
    let sizes = [1_u64, 1_000, 500_000, 2_000_000, 5_000_000, 40_000_000];
    let plans = sizes.into_iter().flat_map(|first| {
        sizes.map(|second| {
            let many = std::iter::repeat_n(first, 900);
            many.chain(std::iter::repeat_n(second, 100)).collect()
        })
    });
    crate::check_oracle(plans, |mut held: Vec<u64>| {
        let total: u64 = held.iter().sum();
        while let Some(run) = merged_next(&held) {
            let merged: u64 = held.drain(run.clone()).sum();
            ensure!(merged <= MOST_MERGED_BYTES, "{merged} bytes at once");
            held.insert(run.start, merged);
        }
        let together = u64::try_from(SEGMENTS_TOGETHER)?;
        let fair = total
            .saturating_mul(together)
            .checked_div(MOST_MERGED_BYTES)
            .unwrap_or(0);
        let most = fair.saturating_mul(2).saturating_add(64);
        ensure!(
            u64::try_from(held.len())? <= most,
            "{} files stay",
            held.len()
        );
        anyhow::Ok(())
    })
}
