use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use anyhow::{Context as _, Result, bail, ensure};
use rivet_envoy_protocol as wire;
use sqlite_embedded::database::{NativeDatabaseHandle, open_database_from_transport};
use sqlite_embedded::types::{
    BindParam, ColumnValue, HEAD_FENCE_MISMATCH_CODE, HEAD_FENCE_MISMATCH_GROUP,
};
use sqlite_embedded::vfs::{CorkClose, SqliteCommitIndeterminateError, SqliteTransport};
use sqlite_embedded::worker::SqliteWorkerFatalError;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Cut {
    Before,
    After,
    Discard,
    Flush,
    StaleGeneration,
    StaleHead,
}

#[derive(Default)]
struct Pages {
    data: BTreeMap<u32, wire::SqliteDirtyPage>,
    generation: u64,
    head: u64,
    cut: Option<Cut>,
    rejected: Option<Cut>,
}

#[derive(Default)]
struct Depot(Mutex<Pages>);

impl Depot {
    fn state(&self) -> Result<MutexGuard<'_, Pages>> {
        self.0.lock().map_err(|error| anyhow::anyhow!("{error}"))
    }

    async fn restart(self: &Arc<Self>) -> Result<NativeDatabaseHandle> {
        let generation = {
            let mut state = self.state()?;
            state.generation = state.generation.saturating_add(1);
            state.generation
        };
        open_database_from_transport(
            Arc::<Self>::clone(self),
            "history".to_owned(),
            generation,
            tokio::runtime::Handle::current(),
            None,
        )
        .await
    }
}

impl Pages {
    fn fence(
        &mut self,
        generation: Option<u64>,
        head: Option<u64>,
    ) -> Result<Option<wire::SqliteErrorResponse>> {
        let generation = generation.context("missing actor generation")?;
        self.rejected = if self.generation != generation {
            Some(Cut::StaleGeneration)
        } else if head.is_some_and(|expected| self.head != expected) {
            Some(Cut::StaleHead)
        } else {
            return Ok(None);
        };
        Ok(Some(wire::SqliteErrorResponse {
            group: HEAD_FENCE_MISMATCH_GROUP.into(),
            code: HEAD_FENCE_MISMATCH_CODE.into(),
            message: "sqlite writer fenced".into(),
        }))
    }
}

#[async_trait::async_trait]
impl SqliteTransport for Depot {
    async fn get_pages(
        &self,
        req: wire::SqliteGetPagesRequest,
    ) -> Result<wire::SqliteGetPagesResponse> {
        let mut state = self.state()?;
        if let Some(err) = state.fence(req.expected_generation, req.expected_head_txid)? {
            return Ok(wire::SqliteGetPagesResponse::SqliteErrorResponse(err));
        }
        let pages = req
            .pgnos
            .into_iter()
            .map(|pgno| wire::SqliteFetchedPage {
                pgno,
                bytes: state.data.get(&pgno).map(|p| p.bytes.clone()),
            })
            .collect();
        Ok(wire::SqliteGetPagesResponse::SqliteGetPagesOk(
            wire::SqliteGetPagesOk {
                pages,
                head_txid: Some(state.head),
            },
        ))
    }

    async fn commit(&self, req: wire::SqliteCommitRequest) -> Result<wire::SqliteCommitResponse> {
        let mut state = self.state()?;
        ensure!(req.expected_head_txid.is_some(), "unfenced write");
        if let Some(err) = state.fence(req.expected_generation, req.expected_head_txid)? {
            return Ok(wire::SqliteCommitResponse::SqliteErrorResponse(err));
        }
        let cut = state.cut.take();
        ensure!(!req.dirty_pages.is_empty());
        if cut.is_some() {
            ensure!(req.dirty_pages.len() > 1);
        }
        if cut != Some(Cut::Before) {
            for page in req.dirty_pages {
                state.data.insert(page.pgno, page);
            }
            state.data.retain(|pgno, _| *pgno <= req.db_size_pages);
            state.head = state.head.saturating_add(1);
        }
        if cut.is_some() {
            return Err(SqliteCommitIndeterminateError("commit".to_owned()).into());
        }
        Ok(wire::SqliteCommitResponse::SqliteCommitOk(
            wire::SqliteCommitOk {
                head_txid: Some(state.head),
            },
        ))
    }

    async fn commit_stage_begin(
        &self,
        _: wire::SqliteCommitStageBeginRequest,
    ) -> Result<wire::SqliteCommitStageBeginResponse> {
        bail!("unexpected staging for small delivery")
    }

    async fn commit_stage_segment(
        &self,
        _: wire::SqliteCommitStageSegmentRequest,
    ) -> Result<wire::SqliteCommitStageSegmentResponse> {
        bail!("unexpected staged segment")
    }

    async fn commit_finalize(
        &self,
        _: wire::SqliteCommitFinalizeRequest,
    ) -> Result<wire::SqliteCommitFinalizeResponse> {
        bail!("unexpected staged publication")
    }
}

async fn insert(db: &NativeDatabaseHandle, id: i64, amount: i64) -> Result<i64> {
    let result = db
        .run(
            "INSERT INTO delivery VALUES (?1,?2,zeroblob(9216)) ON CONFLICT(id) DO NOTHING"
                .to_owned(),
            Some(vec![BindParam::Integer(id), BindParam::Integer(amount)]),
        )
        .await?;
    Ok(result.changes)
}

async fn check(db: &NativeDatabaseHandle, expected: &BTreeMap<i64, i64>) -> Result<()> {
    let rows = db
        .query(
            "SELECT id,amount,payload FROM delivery ORDER BY id".to_owned(),
            None,
        )
        .await?
        .rows;
    ensure!(
        rows.len() == expected.len(),
        "delivery count {} != {}",
        rows.len(),
        expected.len()
    );
    for (row, (&id, &amount)) in rows.iter().zip(expected) {
        ensure!(
            row == &[
                ColumnValue::Integer(id),
                ColumnValue::Integer(amount),
                ColumnValue::Blob(vec![0; 9216])
            ],
            "torn delivery {id}"
        );
    }
    let integrity = db.query("PRAGMA integrity_check".to_owned(), None).await?;
    ensure!(integrity.rows == [vec![ColumnValue::Text("ok".to_owned())]]);
    Ok(())
}

async fn interrupt(
    depot: &Depot,
    db: &NativeDatabaseHandle,
    cut: Cut,
    id: i64,
    amount: i64,
) -> Result<()> {
    let before = depot.state()?.head;
    match cut {
        Cut::Flush | Cut::Discard => {
            db.cork_commits(if cut == Cut::Flush {
                CorkClose::Flush
            } else {
                CorkClose::Discard
            })
            .await?;
            ensure!(insert(db, id, amount).await? == 1);
            ensure!(depot.state()?.head == before);
            db.close_and_wait().await?;
        }
        Cut::After | Cut::Before | Cut::StaleGeneration | Cut::StaleHead => {
            {
                let mut state = depot.state()?;
                state.rejected = None;
                match cut {
                    Cut::StaleGeneration => state.generation = state.generation.saturating_add(1),
                    Cut::StaleHead => state.head = state.head.saturating_add(1),
                    Cut::Before | Cut::After | Cut::Discard | Cut::Flush => state.cut = Some(cut),
                }
            }
            let err = insert(db, id, amount)
                .await
                .err()
                .context("unexpected successful write")?;
            if matches!(cut, Cut::Before | Cut::After) {
                ensure!(err.is::<SqliteCommitIndeterminateError>(), "{err:#}");
                ensure!(depot.state()?.cut.is_none());
            } else {
                ensure!(depot.state()?.rejected == Some(cut), "{err:#}");
                ensure!(err.is::<SqliteWorkerFatalError>(), "{err:#}");
            }
            ensure!(db.clone_fatal_error().is_some());
            ensure!(db.query("SELECT 1".to_owned(), None).await.is_err());
            if let Err(error) = db.close_and_wait().await {
                ensure!(error.is::<SqliteWorkerFatalError>(), "{error:#}");
            }
        }
    }
    let advanced = matches!(cut, Cut::After | Cut::Flush | Cut::StaleHead);
    ensure!(depot.state()?.head == before.saturating_add(u64::from(advanced)));
    Ok(())
}

pub(super) async fn exercise(mut seed: u64) -> Result<u32> {
    let mut schedule = [
        Cut::Before,
        Cut::After,
        Cut::Discard,
        Cut::Flush,
        Cut::StaleGeneration,
        Cut::StaleHead,
    ];
    super::shuffle(&mut schedule, &mut seed);
    let depot = Arc::new(Depot::default());
    let mut db = depot.restart().await?;
    db.exec("CREATE TABLE delivery(id INTEGER PRIMARY KEY,amount INTEGER NOT NULL,payload BLOB NOT NULL)".to_owned()).await?;
    let mut expected = BTreeMap::new();
    let mut completed = 0_u32;
    for (id, cut) in (1_i64..).zip(schedule) {
        let amount = i64::from_le_bytes(super::draw(&mut seed).to_le_bytes());
        interrupt(&depot, &db, cut, id, amount)
            .await
            .with_context(|| format!("{cut:?} at delivery {id}"))?;
        drop(db);
        let landed = matches!(cut, Cut::After | Cut::Flush);
        if landed {
            expected.insert(id, amount);
        }
        db = depot.restart().await?;
        check(&db, &expected)
            .await
            .with_context(|| format!("reopen after {cut:?}"))?;
        ensure!(insert(&db, id, amount).await? == i64::from(!landed));
        expected.insert(id, amount);
        ensure!(insert(&db, id, amount.wrapping_add(1)).await? == 0);
        check(&db, &expected).await?;
        completed = completed.saturating_add(1);
    }
    db.close_and_wait().await?;
    drop(db);
    let reopened = depot.restart().await?;
    check(&reopened, &expected).await?;
    reopened.close_and_wait().await?;
    Ok(completed)
}
