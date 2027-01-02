use anyhow::Result;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rivetkit::{Actor, BindParam, ColumnValue, Ctx};
use serde::{Deserialize, Serialize};

use crate::fork_registry::valid_creator;
use crate::home::{HomeTrust, sealed, trust};

const DOMAIN: &[u8] = b"norn.work-fence/1";
pub(crate) const WORK_FENCE_PATH: &str = "/_norn/work:fence";
const FRESH_MS: u64 = 10 * 60 * 1_000;
const HAS_TABLE_SQL: &str = "SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?1";
const PENDING_OUTBOX_SQL: &str =
    "SELECT 1 FROM \"_norn_outbox\" WHERE \"consumed_commit_seq\" IS NULL LIMIT 1";
const OPEN_EXTERNAL_WORK_SQL: &str =
    "SELECT 1 FROM \"_norn_external_work\" WHERE \"left_commit\" IS NULL LIMIT 1";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct WorkFence`"]
pub struct WorkFence {
    #[doc = "`pub deployment: String`"]
    pub deployment: String,
    #[doc = "`pub namespace: String`"]
    pub namespace: String,
    #[doc = "`pub actor_id: String`"]
    pub actor_id: String,
    #[doc = "`pub operator: String`"]
    pub operator: String,
    #[doc = "`pub asked_ms: u64`"]
    pub asked_ms: u64,
    #[doc = "`pub signature: String`"]
    pub signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct WorkFenced`"]
pub struct WorkFenced {
    #[doc = "`pub format: String`"]
    pub format: String,
    #[doc = "`pub fenced: u64`"]
    pub fenced: u64,
}

impl WorkFence {
    #[must_use]
    #[doc = "`pub fn message(&self) -> Vec<u8>`"]
    pub fn message(&self) -> Vec<u8> {
        sealed(&[
            DOMAIN,
            self.deployment.as_bytes(),
            self.namespace.as_bytes(),
            self.actor_id.as_bytes(),
            self.operator.as_bytes(),
            &self.asked_ms.to_be_bytes(),
        ])
    }

    fn admitted(&self, trust: &HomeTrust, (namespace, actor_id): (&str, &str), now: u64) -> bool {
        let signature = STANDARD.decode(&self.signature).unwrap_or_default();
        self.deployment == trust.deployment()
            && self.namespace == namespace
            && self.actor_id == actor_id
            && valid_creator(&self.operator)
            && self.asked_ms.abs_diff(now) <= FRESH_MS
            && trust.signed(&self.message(), &signature)
    }
}

pub(crate) fn ordered<A: Actor>(ctx: &Ctx<A>, raw: &[u8], now: u64) -> Option<WorkFence> {
    let order: WorkFence = serde_json::from_slice(raw).ok()?;
    order
        .admitted(trust()?, (ctx.namespace(), ctx.actor_id()), now)
        .then_some(order)
}

pub(crate) fn fenced(count: u64) -> WorkFenced {
    WorkFenced {
        format: "norn/work-fence@1".to_owned(),
        fenced: count,
    }
}

async fn any_row<F, Fut>(
    fetch: &F,
    sql: &'static str,
    values: Option<Vec<BindParam>>,
) -> Result<bool>
where
    F: Fn(&'static str, Option<Vec<BindParam>>) -> Fut,
    Fut: Future<Output = Result<Vec<Vec<ColumnValue>>>>,
{
    Ok(!fetch(sql, values).await?.is_empty())
}

async fn has_work_with<F, Fut>(fetch: &F) -> Result<bool>
where
    F: Fn(&'static str, Option<Vec<BindParam>>) -> Fut,
    Fut: Future<Output = Result<Vec<Vec<ColumnValue>>>>,
{
    let has_table = |name: &str| {
        any_row(
            fetch,
            HAS_TABLE_SQL,
            Some(vec![BindParam::Text(name.to_owned())]),
        )
    };
    if has_table("_norn_outbox").await? && any_row(fetch, PENDING_OUTBOX_SQL, None).await? {
        return Ok(true);
    }
    if has_table("_norn_external_work").await?
        && any_row(fetch, OPEN_EXTERNAL_WORK_SQL, None).await?
    {
        return Ok(true);
    }
    Ok(false)
}

pub(crate) async fn has_work<A: Actor>(ctx: &Ctx<A>) -> Result<bool> {
    has_work_with(&|sql, values| crate::home::rows(ctx, sql, values, 1)).await
}

#[cfg(test)]
mod laws {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use anyhow::{Context as _, Result, anyhow, ensure};
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use ed25519_dalek::{Signer as _, SigningKey};
    use rivet_envoy_protocol as protocol;
    use sqlite_embedded::database::{
        NativeDatabaseHandle as Connection, open_database_from_transport,
    };
    use sqlite_embedded::vfs::SqliteTransport;
    use tokio::sync::Mutex;

    use super::{FRESH_MS, WorkFence, has_work_with};
    use crate::home::HomeTrust;

    const NOW: u64 = 1_800_000_000_000;
    const OUTBOX_DDL: &str = r#"CREATE TABLE "_norn_outbox" ("command_id" TEXT NOT NULL PRIMARY KEY, "consumed_commit_seq" INTEGER)"#;
    const WORK_DDL: &str = r#"CREATE TABLE "_norn_external_work" ("command_id" TEXT NOT NULL, "generation" INTEGER NOT NULL, "left_commit" INTEGER, PRIMARY KEY ("command_id", "generation"))"#;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Flaw {
        None,
        Deployment,
        Namespace,
        Actor,
        Operator,
        Old,
        Early,
        Changed,
        Key,
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum WorkState {
        NoTables,
        EmptyOutbox,
        ConsumedOutbox,
        PendingOutboxOnly,
        PendingOutboxWithEmptyExternal,
        ConsumedOutboxAndLeftExternal,
        OpenExternalOnly,
    }

    #[derive(Default)]
    struct PageState {
        head: u64,
        pages: BTreeMap<u32, protocol::SqliteDirtyPage>,
    }

    #[derive(Default)]
    struct Memory(Mutex<PageState>);

    #[async_trait::async_trait]
    impl SqliteTransport for Memory {
        async fn get_pages(
            &self,
            request: protocol::SqliteGetPagesRequest,
        ) -> Result<protocol::SqliteGetPagesResponse> {
            let state = self.0.lock().await;
            ensure!(
                request
                    .expected_head_txid
                    .is_none_or(|head| head == state.head)
            );
            let pages = request
                .pgnos
                .into_iter()
                .map(|pgno| protocol::SqliteFetchedPage {
                    pgno,
                    bytes: state.pages.get(&pgno).map(|page| page.bytes.clone()),
                })
                .collect();
            Ok(protocol::SqliteGetPagesResponse::SqliteGetPagesOk(
                protocol::SqliteGetPagesOk {
                    pages,
                    head_txid: Some(state.head),
                },
            ))
        }

        async fn commit(
            &self,
            request: protocol::SqliteCommitRequest,
        ) -> Result<protocol::SqliteCommitResponse> {
            let mut state = self.0.lock().await;
            ensure!(
                request
                    .expected_head_txid
                    .is_none_or(|head| head == state.head)
            );
            state.head = state.head.checked_add(1).context("head overflow")?;
            state.pages.extend(
                request
                    .dirty_pages
                    .into_iter()
                    .map(|page| (page.pgno, page)),
            );
            state.pages.retain(|&pgno, _| pgno <= request.db_size_pages);
            Ok(protocol::SqliteCommitResponse::SqliteCommitOk(
                protocol::SqliteCommitOk {
                    head_txid: Some(state.head),
                },
            ))
        }

        async fn commit_stage_begin(
            &self,
            _: protocol::SqliteCommitStageBeginRequest,
        ) -> Result<protocol::SqliteCommitStageBeginResponse> {
            Err(anyhow!("unexpected staged commit"))
        }

        async fn commit_stage_segment(
            &self,
            _: protocol::SqliteCommitStageSegmentRequest,
        ) -> Result<protocol::SqliteCommitStageSegmentResponse> {
            Err(anyhow!("unexpected staged segment"))
        }

        async fn commit_finalize(
            &self,
            _: protocol::SqliteCommitFinalizeRequest,
        ) -> Result<protocol::SqliteCommitFinalizeResponse> {
            Err(anyhow!("unexpected staged finalize"))
        }
    }

    async fn open_memory_db() -> Result<Connection> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        open_database_from_transport(
            Arc::new(Memory::default()),
            format!("work-fence-test-{}", NEXT.fetch_add(1, Ordering::Relaxed)),
            1,
            tokio::runtime::Handle::current(),
            None,
        )
        .await
    }

    async fn check_work_state(state: WorkState) -> Result<()> {
        let db = open_memory_db().await?;
        let probe = || async {
            has_work_with(&|sql, values| async { Ok(db.query(sql.to_owned(), values).await?.rows) })
                .await
        };
        match state {
            WorkState::NoTables => {
                ensure!(!probe().await?);
            }
            WorkState::EmptyOutbox => {
                db.exec(OUTBOX_DDL.to_owned()).await?;
                ensure!(!probe().await?);
            }
            WorkState::ConsumedOutbox => {
                db.exec(OUTBOX_DDL.to_owned()).await?;
                db.run(
                    "INSERT INTO \"_norn_outbox\" (\"command_id\", \"consumed_commit_seq\") VALUES ('cmd-1', 5)".to_owned(),
                    None,
                )
                .await?;
                ensure!(!probe().await?);
            }
            WorkState::PendingOutboxOnly => {
                db.exec(OUTBOX_DDL.to_owned()).await?;
                db.run(
                    "INSERT INTO \"_norn_outbox\" (\"command_id\", \"consumed_commit_seq\") VALUES ('cmd-1', NULL)".to_owned(),
                    None,
                )
                .await?;
                ensure!(probe().await?);
                db.run(
                    "UPDATE \"_norn_outbox\" SET \"consumed_commit_seq\" = 6 WHERE \"command_id\" = 'cmd-1'".to_owned(),
                    None,
                )
                .await?;
                ensure!(!probe().await?);
            }
            WorkState::PendingOutboxWithEmptyExternal => {
                db.exec(OUTBOX_DDL.to_owned()).await?;
                db.exec(WORK_DDL.to_owned()).await?;
                db.run(
                    "INSERT INTO \"_norn_outbox\" (\"command_id\", \"consumed_commit_seq\") VALUES ('cmd-1', NULL)".to_owned(),
                    None,
                )
                .await?;
                ensure!(probe().await?);
                db.run(
                    "UPDATE \"_norn_outbox\" SET \"consumed_commit_seq\" = 7 WHERE \"command_id\" = 'cmd-1'".to_owned(),
                    None,
                )
                .await?;
                ensure!(!probe().await?);
            }
            WorkState::ConsumedOutboxAndLeftExternal => {
                db.exec(OUTBOX_DDL.to_owned()).await?;
                db.exec(WORK_DDL.to_owned()).await?;
                db.run(
                    "INSERT INTO \"_norn_outbox\" (\"command_id\", \"consumed_commit_seq\") VALUES ('cmd-1', 5)".to_owned(),
                    None,
                )
                .await?;
                db.run(
                    "INSERT INTO \"_norn_external_work\" (\"command_id\", \"generation\", \"left_commit\") VALUES ('cmd-1', 0, 5)".to_owned(),
                    None,
                )
                .await?;
                ensure!(!probe().await?);
            }
            WorkState::OpenExternalOnly => {
                db.exec(WORK_DDL.to_owned()).await?;
                db.run(
                    "INSERT INTO \"_norn_external_work\" (\"command_id\", \"generation\", \"left_commit\") VALUES ('cmd-1', 0, NULL)".to_owned(),
                    None,
                )
                .await?;
                ensure!(probe().await?);
                db.run(
                    "UPDATE \"_norn_external_work\" SET \"left_commit\" = 8 WHERE \"command_id\" = 'cmd-1'".to_owned(),
                    None,
                )
                .await?;
                ensure!(!probe().await?);
            }
        }
        Ok(())
    }

    #[test]
    fn has_work_detects_unconsumed_outbox_and_open_external_work() -> Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let states = [
            WorkState::NoTables,
            WorkState::EmptyOutbox,
            WorkState::ConsumedOutbox,
            WorkState::PendingOutboxOnly,
            WorkState::PendingOutboxWithEmptyExternal,
            WorkState::ConsumedOutboxAndLeftExternal,
            WorkState::OpenExternalOnly,
        ];
        crate::check_oracle(states, |state| runtime.block_on(check_work_state(state)))
    }

    #[test]
    fn only_a_fresh_order_for_this_cell_by_its_operator_is_taken() -> Result<()> {
        let key = SigningKey::from_bytes(&[9_u8; 32]);
        let public = STANDARD.encode(key.verifying_key().to_bytes());
        let trust = HomeTrust::from_lookup(|name| match name {
            "NORN_HOME_DEPLOYMENT" => Some("prod".to_owned()),
            "NORN_HOME_KEYS" => Some(public.clone()),
            _ => None,
        })?
        .context("test trust")?;
        let flaws = [
            Flaw::None,
            Flaw::Deployment,
            Flaw::Namespace,
            Flaw::Actor,
            Flaw::Operator,
            Flaw::Old,
            Flaw::Early,
            Flaw::Changed,
            Flaw::Key,
        ];
        crate::check_oracle(flaws, |flaw| {
            let named =
                |flawed: Flaw, right: &str| if flaw == flawed { "other" } else { right }.to_owned();
            let late = FRESH_MS.saturating_add(1);
            let mut order = WorkFence {
                deployment: named(Flaw::Deployment, "prod"),
                namespace: named(Flaw::Namespace, "default"),
                actor_id: named(Flaw::Actor, "cell-1"),
                operator: if flaw == Flaw::Operator {
                    ""
                } else {
                    "operator-1"
                }
                .to_owned(),
                asked_ms: match flaw {
                    Flaw::Old => NOW.saturating_sub(late),
                    Flaw::Early => NOW.saturating_add(late),
                    Flaw::None
                    | Flaw::Deployment
                    | Flaw::Namespace
                    | Flaw::Actor
                    | Flaw::Operator
                    | Flaw::Changed
                    | Flaw::Key => NOW.saturating_sub(FRESH_MS),
                },
                signature: String::new(),
            };
            let signer = if flaw == Flaw::Key {
                SigningKey::from_bytes(&[8_u8; 32])
            } else {
                key.clone()
            };
            order.signature = STANDARD.encode(signer.sign(&order.message()).to_bytes());
            if flaw == Flaw::Changed {
                order.operator.push('x');
            }
            let taken = order.admitted(&trust, ("default", "cell-1"), NOW);
            ensure!(taken == (flaw == Flaw::None), "{flaw:?}");
            Ok(())
        })
    }
}
