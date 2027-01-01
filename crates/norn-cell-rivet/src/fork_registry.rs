use anyhow::{Context as _, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rivetkit::{Actor, BindParam, ColumnValue, Ctx};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::fork_core::{Stage, Step, advance, code, stage_of};
use crate::home::{
    HomeTrust, MainExecution, enforced, integer, is_world, rows, sealed, text, trust,
};

const DOMAIN: &[u8] = b"norn.fork/1";
pub(crate) const FORKS_PATH: &str = "/_norn/forks";
const COLUMNS: &str =
    "world, stage, source_actor_id, fork_actor_id, creator, asked_ms, keep_until_ms";
const MOST_FORKS: usize = 10_000;
const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS _norn_host_fork (world TEXT PRIMARY KEY NOT NULL, stage INTEGER NOT NULL, source_actor_id TEXT NOT NULL, fork_actor_id TEXT, creator TEXT NOT NULL, asked_ms INTEGER NOT NULL, keep_until_ms INTEGER)";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct ForkOrder`"]
pub struct ForkOrder {
    #[doc = "`pub deployment: String`"]
    pub deployment: String,
    #[doc = "`pub namespace: String`"]
    pub namespace: String,
    #[doc = "`pub source_actor_id: String`"]
    pub source_actor_id: String,
    #[doc = "`pub world: String`"]
    pub world: String,
    #[doc = "`pub step: Step`"]
    pub step: Step,
    #[doc = "`pub creator: String`"]
    pub creator: String,
    #[doc = "`pub fork_actor_id: Option<String>`"]
    pub fork_actor_id: Option<String>,
    #[doc = "`pub keep_until_ms: Option<u64>`"]
    pub keep_until_ms: Option<u64>,
    #[doc = "`pub signature: String`"]
    pub signature: String,
}

impl ForkOrder {
    #[must_use]
    #[doc = "`pub fn message(&self) -> Vec<u8>`"]
    pub fn message(&self) -> Vec<u8> {
        let step: &[u8] = match self.step {
            Step::Request => b"request",
            Step::Ready => b"ready",
            Step::Discard => b"discard",
            Step::Discarded => b"discarded",
        };
        let keep = self
            .keep_until_ms
            .map_or_else(Vec::new, |at| at.to_be_bytes().to_vec());
        sealed(&[
            DOMAIN,
            self.deployment.as_bytes(),
            self.namespace.as_bytes(),
            self.source_actor_id.as_bytes(),
            self.world.as_bytes(),
            step,
            self.creator.as_bytes(),
            self.fork_actor_id.as_deref().unwrap_or_default().as_bytes(),
            &keep,
        ])
    }

    fn admitted(&self, trust: &HomeTrust, namespace: &str, actor_id: &str) -> bool {
        let named = self
            .fork_actor_id
            .as_deref()
            .is_some_and(|id| !id.is_empty());
        let signature = STANDARD.decode(&self.signature).unwrap_or_default();
        self.deployment == trust.deployment()
            && self.namespace == namespace
            && self.source_actor_id == actor_id
            && is_world(&self.world)
            && !self.creator.is_empty()
            && named == (self.step == Step::Ready)
            && (named || self.fork_actor_id.is_none())
            && trust.signed(&self.message(), &signature)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct ForkRecord`"]
pub struct ForkRecord {
    #[doc = "`pub world: String`"]
    pub world: String,
    #[doc = "`pub stage: Stage`"]
    pub stage: Stage,
    #[doc = "`pub source_actor_id: String`"]
    pub source_actor_id: String,
    #[doc = "`pub fork_actor_id: Option<String>`"]
    pub fork_actor_id: Option<String>,
    #[doc = "`pub creator: String`"]
    pub creator: String,
    #[doc = "`pub asked_ms: u64`"]
    pub asked_ms: u64,
    #[doc = "`pub keep_until_ms: Option<u64>`"]
    pub keep_until_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct ForkAnswer`"]
pub struct ForkAnswer {
    #[doc = "`pub format: String`"]
    pub format: String,
    #[doc = "`pub fork: ForkRecord`"]
    pub fork: ForkRecord,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct ForkList`"]
pub struct ForkList {
    #[doc = "`pub format: String`"]
    pub format: String,
    #[doc = "`pub forks: Vec<ForkRecord>`"]
    pub forks: Vec<ForkRecord>,
}

#[derive(Debug, Default)]
pub(crate) struct ForkRegistry(Mutex<()>);

impl ForkRegistry {
    pub(crate) async fn list<A: Actor>(
        &self,
        ctx: &Ctx<A>,
        _main: &MainExecution,
    ) -> Result<ForkList> {
        ctx.sql().exec(SCHEMA).await?;
        let found = rows(
            ctx,
            &format!("SELECT {COLUMNS} FROM _norn_host_fork ORDER BY asked_ms, world"),
            None,
            MOST_FORKS,
        )
        .await?;
        let forks = found.iter().map(|row| record(row)).collect::<Result<_>>()?;
        Ok(ForkList {
            format: "norn/forks@1".to_owned(),
            forks,
        })
    }

    pub(crate) async fn take<A: Actor>(
        &self,
        ctx: &Ctx<A>,
        _main: &MainExecution,
        raw: &[u8],
    ) -> Result<Option<ForkAnswer>> {
        let Some(order) = trust().and_then(|trust| {
            serde_json::from_slice::<ForkOrder>(raw)
                .ok()
                .filter(|order| order.admitted(trust, ctx.namespace(), ctx.actor_id()))
                .filter(|order| enforced() || matches!(order.step, Step::Discard | Step::Discarded))
        }) else {
            return Ok(None);
        };
        let _alone = self.0.lock().await;
        ctx.sql().exec(SCHEMA).await?;
        let held = held(ctx, &order.world).await?;
        if held.is_none() {
            rows(
                ctx,
                "SELECT world FROM _norn_host_fork",
                None,
                MOST_FORKS - 1,
            )
            .await?;
        }
        let Some(next) = next(held, &order, crate::actor::now_ms()) else {
            return Ok(None);
        };
        write(ctx, &next).await?;
        Ok(Some(ForkAnswer {
            format: "norn/fork@1".to_owned(),
            fork: next,
        }))
    }
}

impl ForkRegistry {
    pub(crate) async fn is_open<A: Actor>(
        &self,
        ctx: &Ctx<A>,
        main: &MainExecution,
        world: &str,
        fork_actor_id: &str,
    ) -> Result<bool> {
        Ok(self.open_actor(ctx, main, world).await?.as_deref() == Some(fork_actor_id))
    }

    pub(crate) async fn open_actor<A: Actor>(
        &self,
        ctx: &Ctx<A>,
        _main: &MainExecution,
        world: &str,
    ) -> Result<Option<String>> {
        ctx.sql().exec(SCHEMA).await?;
        Ok(held(ctx, world)
            .await?
            .filter(|fork| {
                fork.stage == Stage::Ready && fork.source_actor_id == ctx.actor_id()
            })
            .and_then(|fork| fork.fork_actor_id))
    }
}

pub(crate) async fn is_asked<A: Actor>(
    ctx: &Ctx<A>,
    world: &str,
    source_actor_id: &str,
) -> Result<bool> {
    Ok(held(ctx, world).await?.is_some_and(|fork| {
        fork.stage == Stage::Requested && fork.source_actor_id == source_actor_id
    }))
}

fn next(held: Option<ForkRecord>, order: &ForkOrder, now_ms: u64) -> Option<ForkRecord> {
    let stage = advance(held.as_ref().map(|fork| fork.stage), order.step)?;
    let mut fork = held.unwrap_or_else(|| ForkRecord {
        world: order.world.clone(),
        stage,
        source_actor_id: order.source_actor_id.clone(),
        fork_actor_id: None,
        creator: order.creator.clone(),
        asked_ms: now_ms,
        keep_until_ms: order.keep_until_ms,
    });
    if fork.source_actor_id != order.source_actor_id {
        return None;
    }
    if let Some(named) = &order.fork_actor_id {
        if fork
            .fork_actor_id
            .as_ref()
            .is_some_and(|known| known != named)
        {
            return None;
        }
        fork.fork_actor_id = Some(named.clone());
    }
    fork.stage = stage;
    Some(fork)
}

async fn held<A: Actor>(ctx: &Ctx<A>, world: &str) -> Result<Option<ForkRecord>> {
    let found = rows(
        ctx,
        &format!("SELECT {COLUMNS} FROM _norn_host_fork WHERE world = ?1"),
        Some(vec![BindParam::Text(world.to_owned())]),
        1,
    )
    .await?;
    found.first().map(|row| record(row)).transpose()
}

async fn write<A: Actor>(ctx: &Ctx<A>, fork: &ForkRecord) -> Result<()> {
    let optional = |value: Option<&String>| {
        value.map_or(BindParam::Null, |value| BindParam::Text(value.clone()))
    };
    let keep = fork
        .keep_until_ms
        .map(i64::try_from)
        .transpose()?
        .map_or(BindParam::Null, BindParam::Integer);
    let stage = code(fork.stage);
    ctx.sql()
        .run(
            format!("INSERT INTO _norn_host_fork ({COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) ON CONFLICT (world) DO UPDATE SET stage = excluded.stage, fork_actor_id = excluded.fork_actor_id"),
            Some(vec![
                BindParam::Text(fork.world.clone()),
                BindParam::Integer(stage),
                BindParam::Text(fork.source_actor_id.clone()),
                optional(fork.fork_actor_id.as_ref()),
                BindParam::Text(fork.creator.clone()),
                BindParam::Integer(i64::try_from(fork.asked_ms)?),
                keep,
            ]),
        )
        .await?;
    Ok(())
}

fn record(row: &[ColumnValue]) -> Result<ForkRecord> {
    let needed = |at: usize| text(row.get(at)).context("a fork record misses a column");
    let time = |at: usize| integer(row.get(at)).and_then(|at| u64::try_from(at).ok());
    let stage = integer(row.get(1)).context("a fork record misses its stage")?;
    Ok(ForkRecord {
        world: needed(0)?,
        stage: stage_of(stage).context("a fork record has no known stage")?,
        source_actor_id: needed(2)?,
        fork_actor_id: text(row.get(3)),
        creator: needed(4)?,
        asked_ms: time(5).context("a fork record misses its time")?,
        keep_until_ms: time(6),
    })
}
