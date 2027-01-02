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
pub(crate) const MAX_CREATOR_BYTES: usize = 256;
const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS _norn_host_fork (world TEXT PRIMARY KEY NOT NULL, stage INTEGER NOT NULL, source_actor_id TEXT NOT NULL, fork_actor_id TEXT, creator TEXT NOT NULL, asked_ms INTEGER NOT NULL, keep_until_ms INTEGER)";

pub(crate) fn valid_creator(creator: &str) -> bool {
    if creator.is_empty() {
        return false;
    }
    let mut escaped = 0_usize;
    for byte in creator.bytes() {
        if byte < 0x20 || byte == 0x7f {
            return false;
        }
        let width = if matches!(byte, b'"' | b'\\') { 2 } else { 1 };
        escaped = escaped.saturating_add(width);
        if escaped > MAX_CREATOR_BYTES {
            return false;
        }
    }
    true
}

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

    pub(crate) fn admitted(&self, trust: &HomeTrust, namespace: &str, actor_id: &str) -> bool {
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
            .filter(|fork| fork.stage == Stage::Ready && fork.source_actor_id == ctx.actor_id())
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
    if held.is_none() && !valid_creator(&order.creator) {
        return None;
    }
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

#[cfg(test)]
mod laws {
    use anyhow::{Context as _, Result, ensure};
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use ed25519_dalek::{Signer as _, SigningKey};

    use super::{
        ForkList, ForkOrder, ForkRecord, HomeTrust, MAX_CREATOR_BYTES, MOST_FORKS, Stage, Step,
        next, valid_creator,
    };
    use crate::home::written;

    const DEPLOYMENT: &str = "prod";
    const NAMESPACE: &str = "default";
    const SOURCE_ACTOR: &str = "00000000-0000-0000-0000-000000000001";
    const FORK_ACTOR: &str = "00000000-0000-0000-0000-000000000002";
    const WORLD: &str = "0123456789abcdef0123456789abcdef";

    fn trust_and_key() -> Result<(HomeTrust, SigningKey)> {
        let key = SigningKey::from_bytes(&[9_u8; 32]);
        let public = STANDARD.encode(key.verifying_key().to_bytes());
        let trust = HomeTrust::from_lookup(|name| match name {
            "NORN_HOME_DEPLOYMENT" => Some(DEPLOYMENT.to_owned()),
            "NORN_HOME_KEYS" => Some(public.clone()),
            "NORN_HOME_ENFORCED" => Some("true".to_owned()),
            _ => None,
        })?
        .context("test trust")?;
        Ok((trust, key))
    }

    fn signed_order(key: &SigningKey, step: Step, creator: &str) -> ForkOrder {
        let mut order = ForkOrder {
            deployment: DEPLOYMENT.to_owned(),
            namespace: NAMESPACE.to_owned(),
            source_actor_id: SOURCE_ACTOR.to_owned(),
            world: WORLD.to_owned(),
            step,
            creator: creator.to_owned(),
            fork_actor_id: (step == Step::Ready).then(|| FORK_ACTOR.to_owned()),
            keep_until_ms: None,
            signature: String::new(),
        };
        order.signature = STANDARD.encode(key.sign(&order.message()).to_bytes());
        order
    }

    fn creator_corpus() -> Vec<(String, bool)> {
        let half = MAX_CREATOR_BYTES.div_euclid(2);
        vec![
            (String::new(), false),
            ("a".to_owned(), true),
            ("operator-1".to_owned(), true),
            ("a".repeat(MAX_CREATOR_BYTES.saturating_sub(1)), true),
            ("a".repeat(MAX_CREATOR_BYTES), true),
            ("\u{00e9}".repeat(half), true),
            ("\"".repeat(half), true),
            ("\\".repeat(half), true),
            (
                format!("{}\"", "a".repeat(MAX_CREATOR_BYTES.saturating_sub(2))),
                true,
            ),
            ("a".repeat(MAX_CREATOR_BYTES.saturating_add(1)), false),
            ("\u{00e9}".repeat(half.saturating_add(1)), false),
            ("\"".repeat(half.saturating_add(1)), false),
            ("\\".repeat(half.saturating_add(1)), false),
            (
                format!("{}\"", "a".repeat(MAX_CREATOR_BYTES.saturating_sub(1))),
                false,
            ),
            ("\0".to_owned(), false),
            ("\x01".to_owned(), false),
            ("\x01".repeat(MAX_CREATOR_BYTES), false),
            ("op\n1".to_owned(), false),
            ("op\r1".to_owned(), false),
            ("op\t1".to_owned(), false),
            ("op\x1f1".to_owned(), false),
            ("op\x7f1".to_owned(), false),
            ("a".repeat(512), false),
            ("a".repeat(16_384), false),
        ]
    }

    #[test]
    fn fork_order_admitted_bounds_creator_bytes_and_keeps_full_list_within_limit() -> Result<()> {
        let (trust, key) = trust_and_key()?;
        let steps = [Step::Request, Step::Ready, Step::Discard, Step::Discarded];
        let mut cases = Vec::new();
        for (creator, valid_new) in creator_corpus() {
            for step in steps {
                cases.push((step, creator.clone(), valid_new));
            }
        }
        crate::check_oracle(cases, |(step, creator, valid_new)| {
            ensure!(valid_creator(&creator) == valid_new);
            if valid_new {
                let json_len = serde_json::to_string(&creator)?.len().saturating_sub(2);
                ensure!(json_len <= MAX_CREATOR_BYTES);
            }
            let order = signed_order(&key, step, &creator);
            ensure!(
                order.admitted(&trust, NAMESPACE, SOURCE_ACTOR) != creator.is_empty(),
                "step={step:?} len={}",
                creator.len()
            );
            let made = next(None, &order, 100).is_some();
            ensure!(made == (valid_new && step == Step::Request));
            Ok(())
        })?;
        let worst_creator = "\"".repeat(MAX_CREATOR_BYTES.div_euclid(2));
        ensure!(valid_creator(&worst_creator));
        let full = ForkList {
            format: "norn/forks@1".to_owned(),
            forks: (0..MOST_FORKS)
                .map(|index| ForkRecord {
                    world: format!("{index:032x}"),
                    stage: Stage::Discarding,
                    source_actor_id: SOURCE_ACTOR.to_owned(),
                    fork_actor_id: Some(FORK_ACTOR.to_owned()),
                    creator: worst_creator.clone(),
                    asked_ms: u64::MAX,
                    keep_until_ms: Some(u64::MAX),
                })
                .collect(),
        };
        let encoded = written(&full)?;
        ensure!(!encoded.is_empty());
        Ok(())
    }

    #[test]
    fn legacy_creators_can_complete_or_discard_existing_forks_without_creating_new_rows()
    -> Result<()> {
        let (trust, key) = trust_and_key()?;
        let legacy_creators = [
            "x".repeat(512),
            "\"".repeat(MAX_CREATOR_BYTES),
            "\x01".repeat(64),
            "legacy\ncreator\x7f".to_owned(),
        ];
        crate::check_oracle(legacy_creators, |creator| {
            ensure!(!valid_creator(&creator));
            let request = signed_order(&key, Step::Request, &creator);
            ensure!(next(None, &request, 20).is_none());
            let stored = ForkRecord {
                world: WORLD.to_owned(),
                stage: Stage::Requested,
                source_actor_id: SOURCE_ACTOR.to_owned(),
                fork_actor_id: None,
                creator: creator.clone(),
                asked_ms: 10,
                keep_until_ms: None,
            };
            let again = next(Some(stored.clone()), &request, 20).context("legacy request")?;
            ensure!(again == stored);
            let ready = signed_order(&key, Step::Ready, &creator);
            ensure!(ready.admitted(&trust, NAMESPACE, SOURCE_ACTOR));
            ensure!(next(None, &ready, 20).is_none());
            let made = next(Some(stored), &ready, 20).context("legacy ready")?;
            ensure!(made.stage == Stage::Ready);
            ensure!(made.creator == creator);
            ensure!(made.fork_actor_id.as_deref() == Some(FORK_ACTOR));
            let discard = signed_order(&key, Step::Discard, &creator);
            ensure!(discard.admitted(&trust, NAMESPACE, SOURCE_ACTOR));
            ensure!(next(None, &discard, 30).is_none());
            let discarding = next(Some(made), &discard, 30).context("legacy discard")?;
            ensure!(discarding.stage == Stage::Discarding);
            ensure!(discarding.creator == creator);
            let discarded = signed_order(&key, Step::Discarded, &creator);
            ensure!(discarded.admitted(&trust, NAMESPACE, SOURCE_ACTOR));
            ensure!(next(None, &discarded, 40).is_none());
            let done = next(Some(discarding), &discarded, 40).context("legacy discarded")?;
            ensure!(done.stage == Stage::Discarded);
            ensure!(done.creator == creator);
            Ok(())
        })
    }
}
