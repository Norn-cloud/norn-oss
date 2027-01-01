use std::sync::{Arc, OnceLock};

use anyhow::{Context as _, Result, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, VerifyingKey};
use norn_api::scope::CellScope;
use rivetkit::{Actor, ActorKeySegment, BindParam, ColumnValue, Ctx};
use serde::{Deserialize, Serialize};

use crate::seat_core::{Facts, Kind, Lineage, Paper, Pin, Seat, seat};

const DOMAIN: &[u8] = b"norn.home/1";
#[doc = "`pub const HOME_PATH: &str`"]
pub const HOME_PATH: &str = "/_norn/home";
#[doc = "`pub const FORK_SEGMENT: &str`"]
pub const FORK_SEGMENT: &str = "fork";
const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS _norn_host_home (id INTEGER PRIMARY KEY CHECK (id = 1), certificate TEXT, source TEXT, quarantine TEXT)";

static TRUST: OnceLock<HomeTrust> = OnceLock::new();

pub(crate) fn trust() -> Option<&'static HomeTrust> {
    TRUST.get()
}

#[derive(Debug, Clone)]
#[doc = "`pub struct HomeTrust`"]
pub struct HomeTrust {
    deployment: String,
    keys: Vec<VerifyingKey>,
    enforced: bool,
}

impl HomeTrust {
    #[doc = "`pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Option<Self>>`\n\n# Errors\n\n`Result<Option<Self>>`"]
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Option<Self>> {
        let value = |name: &str| lookup(name).filter(|text| !text.trim().is_empty());
        let (deployment, keys) = match (value("NORN_HOME_DEPLOYMENT"), value("NORN_HOME_KEYS")) {
            (None, None) => return Ok(None),
            (Some(deployment), Some(keys)) => (deployment, keys),
            (Some(_), None) | (None, Some(_)) => {
                bail!("NORN_HOME_DEPLOYMENT and NORN_HOME_KEYS are set together")
            }
        };
        let keys = keys
            .split(',')
            .map(|key| {
                let bytes: [u8; 32] = STANDARD
                    .decode(key.trim())
                    .ok()
                    .and_then(|bytes| bytes.try_into().ok())
                    .context("NORN_HOME_KEYS holds base64 Ed25519 public keys")?;
                VerifyingKey::from_bytes(&bytes).context("NORN_HOME_KEYS holds an invalid key")
            })
            .collect::<Result<Vec<_>>>()?;
        if keys.len() > 2 {
            bail!("NORN_HOME_KEYS holds the current key and at most one previous key");
        }
        Ok(Some(Self {
            deployment,
            keys,
            enforced: value("NORN_HOME_ENFORCED").as_deref() == Some("true"),
        }))
    }

    pub(crate) fn deployment(&self) -> &str {
        &self.deployment
    }

    pub(crate) fn signed(&self, message: &[u8], signature: &[u8]) -> bool {
        Signature::from_slice(signature).is_ok_and(|signature| {
            self.keys
                .iter()
                .any(|key| key.verify_strict(message, &signature).is_ok())
        })
    }
}

pub(crate) fn sealed(parts: &[&[u8]]) -> Vec<u8> {
    let mut message = Vec::new();
    for part in parts {
        message.extend_from_slice(&u64::try_from(part.len()).unwrap_or(u64::MAX).to_be_bytes());
        message.extend_from_slice(part);
    }
    message
}

#[doc = "`pub fn install_home_trust(trust: HomeTrust)`"]
pub fn install_home_trust(trust: HomeTrust) {
    let _first = TRUST.set(trust);
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct HomeCertificate`"]
pub struct HomeCertificate {
    #[doc = "`pub deployment: String`"]
    pub deployment: String,
    #[doc = "`pub namespace: String`"]
    pub namespace: String,
    #[doc = "`pub actor_id: String`"]
    pub actor_id: String,
    #[doc = "`pub org_id: String`"]
    pub org_id: String,
    #[doc = "`pub environment_id: String`"]
    pub environment_id: String,
    #[doc = "`pub world: Option<String>`"]
    pub world: Option<String>,
    #[doc = "`pub signature: String`"]
    pub signature: String,
}

impl HomeCertificate {
    #[must_use]
    #[doc = "`pub fn message(&self) -> Vec<u8>`"]
    pub fn message(&self) -> Vec<u8> {
        let world = self.world.as_deref().unwrap_or_default();
        let kind: &[u8] = if self.world.is_some() {
            b"fork"
        } else {
            b"main"
        };
        sealed(&[
            DOMAIN,
            self.deployment.as_bytes(),
            self.namespace.as_bytes(),
            self.actor_id.as_bytes(),
            self.org_id.as_bytes(),
            self.environment_id.as_bytes(),
            kind,
            world.as_bytes(),
        ])
    }

    fn signed(&self, trust: &HomeTrust) -> bool {
        STANDARD
            .decode(&self.signature)
            .is_ok_and(|signature| trust.signed(&self.message(), &signature))
    }

    fn paper(&self, trust: &HomeTrust, place: &Place) -> Paper {
        let own = self.signed(trust)
            && self.deployment == trust.deployment
            && self.namespace == place.namespace
            && self.actor_id == place.actor_id
            && place.scope.as_ref().is_some_and(|scope| {
                (scope.org_id.as_str(), scope.environment_id.as_str())
                    == (self.org_id.as_str(), self.environment_id.as_str())
            })
            && self.world == place.world;
        match (own, &self.world) {
            (false, _) => Paper::Foreign,
            (true, None) => Paper::Own(Kind::Main),
            (true, Some(_)) => Paper::Own(Kind::Fork),
        }
    }
}

struct Place {
    namespace: String,
    actor_id: String,
    scope: Option<CellScope>,
    world: Option<String>,
}

pub(crate) fn place_of_key(key: &[ActorKeySegment]) -> (Option<CellScope>, Option<String>) {
    let scope = |raw: &str| crate::config::parse_scope_pair(raw).ok();
    match key {
        [ActorKeySegment::String(home)] => (scope(home), None),
        [
            ActorKeySegment::String(home),
            ActorKeySegment::String(fork),
            ActorKeySegment::String(world),
        ] if fork == FORK_SEGMENT && is_world(world) => (scope(home), Some(world.clone())),
        _ => (None, None),
    }
}

pub(crate) fn is_world(text: &str) -> bool {
    text.len() == 32
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[derive(Debug)]
pub(crate) struct MainExecution(());

#[derive(Debug)]
pub(crate) struct CertRetry(());

#[derive(Debug)]
pub(crate) enum Standing {
    Main(MainExecution),
    Uncertified(CertRetry),
    Preview,
    Refused,
}

impl Standing {
    pub(crate) const fn name(&self) -> &'static str {
        match self {
            Self::Main(_) => "main",
            Self::Uncertified(_) => "uncertified",
            Self::Preview => "preview",
            Self::Refused => "refused",
        }
    }
}

#[derive(Debug, Default)]
struct Stored {
    certificate: Option<String>,
    source: Option<String>,
    quarantined: bool,
    pinned: Option<String>,
}

pub(crate) fn text(value: Option<&ColumnValue>) -> Option<String> {
    match value {
        Some(ColumnValue::Text(text)) => Some(text.clone()),
        Some(
            ColumnValue::Null
            | ColumnValue::Integer(_)
            | ColumnValue::Float(_)
            | ColumnValue::Blob(_),
        )
        | None => None,
    }
}

async fn has_table<A: Actor>(ctx: &Ctx<A>, name: &str) -> Result<bool> {
    let found = ctx
        .sql()
        .query(
            "SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?1",
            Some(vec![BindParam::Text(name.to_owned())]),
        )
        .await?;
    Ok(!found.rows.is_empty())
}

async fn commits<A: Actor>(ctx: &Ctx<A>) -> Result<Option<u64>> {
    if !has_table(ctx, "_norn_ledger").await? {
        return Ok(None);
    }
    let found = ctx
        .sql()
        .query(
            "SELECT COALESCE(MAX(\"commit_seq\"), 0) FROM \"_norn_ledger\"",
            None,
        )
        .await?;
    Ok(match found.rows.first().and_then(|row| row.first()) {
        Some(ColumnValue::Integer(count)) => u64::try_from(*count).ok(),
        Some(
            ColumnValue::Null | ColumnValue::Float(_) | ColumnValue::Text(_) | ColumnValue::Blob(_),
        )
        | None => None,
    })
}

async fn stored<A: Actor>(ctx: &Ctx<A>) -> Result<Stored> {
    let mut stored = Stored::default();
    if has_table(ctx, "_norn_host_home").await? {
        let found = ctx
            .sql()
            .query(
                "SELECT certificate, source, quarantine FROM _norn_host_home WHERE id = 1",
                None,
            )
            .await?;
        if let Some(row) = found.rows.first() {
            stored.certificate = text(row.first());
            stored.source = text(row.get(1));
            stored.quarantined = text(row.get(2)).is_some();
        }
    }
    if has_table(ctx, "_norn_meta").await? {
        let found = ctx
            .sql()
            .query(
                "SELECT \"value\" FROM \"_norn_meta\" WHERE \"key\" = 'fork:world'",
                None,
            )
            .await?;
        stored.pinned = text(found.rows.first().and_then(|row| row.first()));
    }
    Ok(stored)
}

fn lineage<A: Actor>(ctx: &Ctx<A>, place: &Place, stored: &Stored) -> Lineage {
    let chain = ctx.fork_chain();
    match chain.as_slice() {
        [] => Lineage::Origin,
        [link] => {
            if stored.source.as_ref() == Some(&link.actor_id)
                && is_home_key(&link.key, place.scope.as_ref())
            {
                Lineage::Source
            } else {
                Lineage::Other
            }
        }
        _ => Lineage::Other,
    }
}

fn is_home_key(key: &[ActorKeySegment], scope: Option<&CellScope>) -> bool {
    let (found, world) = place_of_key(key);
    world.is_none() && found.is_some() && found.as_ref() == scope
}

impl Stored {
    fn paper(&self, place: &Place) -> Paper {
        self.certificate.as_deref().map_or(Paper::Missing, |raw| {
            serde_json::from_str::<HomeCertificate>(raw)
                .ok()
                .zip(TRUST.get())
                .map_or(Paper::Foreign, |(paper, trust)| paper.paper(trust, place))
        })
    }
}

fn place<A: Actor>(ctx: &Ctx<A>) -> Place {
    let (scope, world) = place_of_key(ctx.key());
    Place {
        namespace: ctx.namespace().to_owned(),
        actor_id: ctx.actor_id().to_owned(),
        scope,
        world,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct HomeProbe`"]
pub struct HomeProbe {
    #[doc = "`pub format: String`"]
    pub format: String,
    #[doc = "`pub actor_id: String`"]
    pub actor_id: String,
    #[doc = "`pub namespace: String`"]
    pub namespace: String,
    #[doc = "`pub standing: String`"]
    pub standing: String,
    #[doc = "`pub certified: bool`"]
    pub certified: bool,
    #[doc = "`pub adopted: bool`"]
    pub adopted: bool,
    #[doc = "`pub quarantined: bool`"]
    pub quarantined: bool,
    #[doc = "`pub commits: Option<u64>`"]
    pub commits: Option<u64>,
}

#[derive(Debug, Default)]
pub(crate) struct Home(tokio::sync::RwLock<Option<Arc<Standing>>>);

impl Home {
    pub(crate) async fn settle<A: Actor>(&self, ctx: &Ctx<A>) -> Result<Arc<Standing>> {
        let mut held = self.0.write().await;
        let found = Arc::new(standing(ctx).await?);
        *held = Some(Arc::clone(&found));
        Ok(found)
    }

    pub(crate) async fn answer<A: Actor>(
        &self,
        ctx: &Ctx<A>,
        certificate: Option<&[u8]>,
    ) -> Result<Option<HomeProbe>> {
        if let Some(raw) = certificate {
            if !accept(ctx, raw).await? {
                return Ok(None);
            }
            self.settle(ctx).await?;
        }
        let place = place(ctx);
        let stored = stored(ctx).await?;
        Ok(Some(HomeProbe {
            format: "norn/home@1".to_owned(),
            actor_id: place.actor_id.clone(),
            namespace: place.namespace.clone(),
            standing: self.now().await.name().to_owned(),
            certified: matches!(stored.paper(&place), Paper::Own(_)),
            adopted: stored.source.is_some() && stored.pinned == place.world,
            quarantined: stored.quarantined,
            commits: commits(ctx).await?,
        }))
    }

    pub(crate) async fn now(&self) -> Arc<Standing> {
        self.0
            .read()
            .await
            .clone()
            .unwrap_or_else(|| Arc::new(Standing::Refused))
    }
}

async fn standing<A: Actor>(ctx: &Ctx<A>) -> Result<Standing> {
    let place = place(ctx);
    let stored = stored(ctx).await?;
    let facts = Facts {
        key: place.scope.as_ref().map(|_scope| {
            if place.world.is_some() {
                Kind::Fork
            } else {
                Kind::Main
            }
        }),
        paper: stored.paper(&place),
        pin: match (&stored.pinned, &place.world) {
            (None, _) => Pin::Absent,
            (Some(pinned), Some(world)) if pinned == world => Pin::Named,
            (Some(_), _) => Pin::Other,
        },
        lineage: lineage(ctx, &place, &stored),
        quarantined: stored.quarantined,
    };
    Ok(match seat(facts) {
        Seat::Main => Standing::Main(MainExecution(())),
        Seat::Uncertified if !TRUST.get().is_some_and(|trust| trust.enforced) => {
            Standing::Main(MainExecution(()))
        }
        Seat::Uncertified => Standing::Uncertified(CertRetry(())),
        Seat::Preview => Standing::Preview,
        Seat::Refused => Standing::Refused,
    })
}

async fn accept<A: Actor>(ctx: &Ctx<A>, raw: &[u8]) -> Result<bool> {
    let Some(trust) = TRUST.get() else {
        return Ok(false);
    };
    let Ok(certificate) = serde_json::from_slice::<HomeCertificate>(raw) else {
        return Ok(false);
    };
    if !matches!(certificate.paper(trust, &place(ctx)), Paper::Own(_)) {
        return Ok(false);
    }
    keep(ctx, "certificate", &serde_json::to_string(&certificate)?).await?;
    Ok(true)
}

pub(crate) async fn keep_source<A: Actor>(ctx: &Ctx<A>, actor_id: &str) -> Result<()> {
    keep(ctx, "source", actor_id).await
}

pub(crate) async fn quarantine<A: Actor>(ctx: &Ctx<A>, reason: &str) -> Result<()> {
    keep(ctx, "quarantine", reason).await
}

pub(crate) async fn forget_source<A: Actor>(ctx: &Ctx<A>) -> Result<()> {
    if has_table(ctx, "_norn_host_home").await? {
        ctx.sql()
            .run("DELETE FROM _norn_host_home WHERE id = 1", None)
            .await?;
    }
    Ok(())
}

async fn keep<A: Actor>(ctx: &Ctx<A>, column: &'static str, value: &str) -> Result<()> {
    ctx.sql().exec(SCHEMA).await?;
    ctx.sql()
        .run(
            format!(
                "INSERT INTO _norn_host_home (id, {column}) VALUES (1, ?1) ON CONFLICT (id) DO UPDATE SET {column} = excluded.{column}"
            ),
            Some(vec![BindParam::Text(value.to_owned())]),
        )
        .await?;
    Ok(())
}

pub(crate) async fn asked_world<A: Actor>(
    ctx: &Ctx<A>,
    source: &rivetkit_core::ForkLink,
) -> Result<Result<String, &'static str>> {
    let place = place(ctx);
    let Some(world) = place.world else {
        return Ok(Err("this key is not a fork's"));
    };
    if !is_home_key(&source.key, place.scope.as_ref()) {
        return Ok(Err("the fork was made from another cell"));
    }
    if has_table(ctx, "_norn_host_fork").await?
        && crate::fork_registry::is_asked(ctx, &world, &source.actor_id).await?
    {
        Ok(Ok(world))
    } else {
        Ok(Err("the source never asked for this fork"))
    }
}
