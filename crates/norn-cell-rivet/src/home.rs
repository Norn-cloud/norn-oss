use std::sync::{Arc, OnceLock};

use anyhow::{Context as _, Result, bail};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, VerifyingKey};
use norn_api::scope::CellScope;
use norn_cell::{CellError, ForkPin};
use rivetkit::{Actor, ActorKeySegment, BindParam, ColumnValue, Ctx};
use serde::{Deserialize, Serialize};

use crate::seat_core::{Facts, Kind, Lineage, Offer, Paper, Pin, Seat, admits, seat};

const DOMAIN: &[u8] = b"norn.home/1";
const MOVE_DOMAIN: &[u8] = b"norn.home-move/1";
#[doc = "`pub const HOME_PATH: &str`"]
pub const HOME_PATH: &str = "/_norn/home";
#[doc = "`pub const FORK_SEGMENT: &str`"]
pub const FORK_SEGMENT: &str = "fork";
const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS _norn_host_home (id INTEGER PRIMARY KEY CHECK (id = 1), certificate TEXT, source TEXT, quarantine TEXT)";

const MOST_BYTES: usize = 8 * 1024 * 1024;

static TRUST: OnceLock<HomeTrust> = OnceLock::new();

pub(crate) fn trust() -> Option<&'static HomeTrust> {
    TRUST.get()
}

pub(crate) fn enforced() -> bool {
    trust().is_some_and(|trust| trust.enforced)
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
        let enforced = match value("NORN_HOME_ENFORCED").as_deref().map(str::trim) {
            None | Some("false") => false,
            Some("true") => true,
            Some(_) => bail!("NORN_HOME_ENFORCED is true or false"),
        };
        let (deployment, keys) = match (value("NORN_HOME_DEPLOYMENT"), value("NORN_HOME_KEYS")) {
            (None, None) if enforced => {
                bail!("NORN_HOME_ENFORCED needs NORN_HOME_DEPLOYMENT and NORN_HOME_KEYS")
            }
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
            enforced,
        }))
    }

    pub(crate) fn deployment(&self) -> &str {
        &self.deployment
    }

    pub(crate) fn signed(&self, message: &[u8], signature: &[u8]) -> bool {
        self.signer(message, signature).is_some()
    }

    fn signer(&self, message: &[u8], signature: &[u8]) -> Option<Signer> {
        let signature = Signature::from_slice(signature).ok()?;
        let at = self
            .keys
            .iter()
            .position(|key| key.verify_strict(message, &signature).is_ok())?;
        Some(if at == 0 {
            Signer::Current
        } else {
            Signer::Previous
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Signer {
    Current,
    Previous,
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

    fn signer(&self, trust: &HomeTrust) -> Option<Signer> {
        let signature = STANDARD.decode(&self.signature).ok()?;
        trust.signer(&self.message(), &signature)
    }

    fn names(&self, place: &Place) -> bool {
        self.namespace == place.namespace
            && self.actor_id == place.actor_id
            && place.scope.as_ref().is_some_and(|scope| {
                (scope.org_id.as_str(), scope.environment_id.as_str())
                    == (self.org_id.as_str(), self.environment_id.as_str())
            })
            && self.world == place.world
    }

    fn paper(&self, trust: &HomeTrust, place: &Place) -> Paper {
        let valid = self.signer(trust).is_some() && self.deployment == trust.deployment;
        match (self.names(place), valid, &self.world) {
            (false, _, _) => Paper::Foreign,
            (true, false, _) => Paper::Displaced,
            (true, true, None) => Paper::Own(Kind::Main),
            (true, true, Some(_)) => Paper::Own(Kind::Fork),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct HomeMove`"]
pub struct HomeMove {
    #[doc = "`pub replaces: HomeCertificate`"]
    pub replaces: HomeCertificate,
    #[doc = "`pub certificate: HomeCertificate`"]
    pub certificate: HomeCertificate,
    #[doc = "`pub signature: String`"]
    pub signature: String,
}

impl HomeMove {
    #[must_use]
    #[doc = "`pub fn message(&self) -> Vec<u8>`"]
    pub fn message(&self) -> Vec<u8> {
        sealed(&[
            MOVE_DOMAIN,
            &self.replaces.message(),
            self.replaces.signature.as_bytes(),
            &self.certificate.message(),
            self.certificate.signature.as_bytes(),
        ])
    }

    fn replaces(&self, trust: &HomeTrust, held: Option<&HomeCertificate>) -> bool {
        let signature = STANDARD.decode(&self.signature).unwrap_or_default();
        trust.signer(&self.message(), &signature) == Some(Signer::Current)
            && self.certificate.signer(trust) == Some(Signer::Current)
            && held == Some(&self.replaces)
    }
}

struct Place {
    namespace: String,
    actor_id: String,
    scope: Option<CellScope>,
    world: Option<String>,
}

impl Place {
    fn kind(&self) -> Option<Kind> {
        self.scope.as_ref().map(|_scope| {
            if self.world.is_some() {
                Kind::Fork
            } else {
                Kind::Main
            }
        })
    }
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
    pinned: Option<Result<ForkPin, CellError>>,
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

pub(crate) fn integer(value: Option<&ColumnValue>) -> Option<i64> {
    match value {
        Some(ColumnValue::Integer(value)) => Some(*value),
        Some(
            ColumnValue::Null | ColumnValue::Float(_) | ColumnValue::Text(_) | ColumnValue::Blob(_),
        )
        | None => None,
    }
}

pub(crate) async fn rows<A: Actor>(
    ctx: &Ctx<A>,
    sql: &str,
    values: Option<Vec<BindParam>>,
    most: usize,
) -> Result<Vec<Vec<ColumnValue>>> {
    let found = ctx.sql().query(sql, values).await?;
    if !crate::seat_core::fits(found.rows.len(), most) {
        bail!("a host read found more than {most} rows");
    }
    Ok(found.rows)
}

#[doc = "`pub fn written(value: &impl Serialize) -> Result<String>`\n\n# Errors\n\n`Result<String>`"]
pub fn written(value: &impl Serialize) -> Result<String> {
    let text = serde_json::to_string(value)?;
    if !crate::seat_core::fits(text.len(), MOST_BYTES) {
        bail!("a host message is too long");
    }
    Ok(text)
}

pub(crate) async fn has_table<A: Actor>(ctx: &Ctx<A>, name: &str) -> Result<bool> {
    let found = rows(
        ctx,
        "SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?1",
        Some(vec![BindParam::Text(name.to_owned())]),
        1,
    )
    .await?;
    Ok(!found.is_empty())
}

async fn commits<A: Actor>(ctx: &Ctx<A>) -> Result<Option<u64>> {
    if !has_table(ctx, "_norn_ledger").await? {
        return Ok(None);
    }
    let found = rows(
        ctx,
        "SELECT COALESCE(MAX(\"commit_seq\"), 0) FROM \"_norn_ledger\"",
        None,
        1,
    )
    .await?;
    Ok(found
        .first()
        .and_then(|row| integer(row.first()))
        .and_then(|count| u64::try_from(count).ok()))
}

async fn stored<A: Actor>(ctx: &Ctx<A>) -> Result<Stored> {
    let mut stored = Stored::default();
    if has_table(ctx, "_norn_host_home").await? {
        let found = rows(
            ctx,
            "SELECT certificate, source, quarantine FROM _norn_host_home",
            None,
            1,
        )
        .await?;
        if let Some(row) = found.first() {
            read_home_row(row, &mut stored);
        }
    }
    if has_table(ctx, "_norn_meta").await? {
        let keys = ForkPin::KEYS.map(|key| BindParam::Text(key.to_owned()));
        let found = rows(
            ctx,
            "SELECT \"key\", \"value\" FROM \"_norn_meta\" WHERE \"key\" IN (?1, ?2, ?3, ?4)",
            Some(keys.to_vec()),
            ForkPin::KEYS.len(),
        )
        .await?;
        stored.pinned = ForkPin::from_meta(
            found
                .iter()
                .filter_map(|row| Some((text(row.first())?, text(row.get(1)).unwrap_or_default())))
                .collect(),
        )
        .transpose();
    }
    Ok(stored)
}

fn lineage<A: Actor>(ctx: &Ctx<A>, place: &Place, stored: &Stored) -> Lineage {
    let chain = ctx.fork_chain();
    match chain.as_slice() {
        [] if stored.source.is_none() => Lineage::Origin,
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
    fn pin(&self, place: &Place) -> Pin {
        match (&self.pinned, &place.world) {
            (None, _) => Pin::Absent,
            (Some(Ok(pin)), Some(world)) if pin.adopted_from_main_as(world) => Pin::Named,
            (Some(_), _) => Pin::Other,
        }
    }

    fn held(&self) -> Option<HomeCertificate> {
        serde_json::from_str(self.certificate.as_deref()?).ok()
    }

    fn paper_with(&self, trust: Option<&HomeTrust>, place: &Place) -> Paper {
        if self.certificate.is_none() {
            return Paper::Missing;
        }
        self.held()
            .zip(trust)
            .map_or(Paper::Foreign, |(paper, trust)| paper.paper(trust, place))
    }

    fn facts(
        &self,
        trust: Option<&HomeTrust>,
        place: &Place,
        lineage: Lineage,
        enforced: bool,
    ) -> Facts {
        Facts {
            key: place.kind(),
            paper: self.paper_with(trust, place),
            pin: self.pin(place),
            lineage,
            quarantined: self.quarantined,
            enforced,
        }
    }
}

fn read_home_row(row: &[ColumnValue], stored: &mut Stored) {
    stored.certificate = match row.first() {
        None | Some(ColumnValue::Null) => None,
        Some(ColumnValue::Text(raw)) => Some(raw.clone()),
        Some(ColumnValue::Integer(_) | ColumnValue::Float(_) | ColumnValue::Blob(_)) => {
            Some(String::new())
        }
    };
    match row.get(1) {
        None | Some(ColumnValue::Null) => stored.source = None,
        Some(ColumnValue::Text(raw)) => stored.source = Some(raw.clone()),
        Some(ColumnValue::Integer(_) | ColumnValue::Float(_) | ColumnValue::Blob(_)) => {
            stored.source = None;
            stored.quarantined = true;
        }
    }
    if !matches!(row.get(2), None | Some(ColumnValue::Null)) {
        stored.quarantined = true;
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
    #[doc = "`pub enforced: bool`"]
    pub enforced: bool,
    #[doc = "`pub commits: Option<u64>`"]
    pub commits: Option<u64>,
    #[serde(default)]
    #[doc = "`pub paper: Option<HomeCertificate>`"]
    pub paper: Option<HomeCertificate>,
}

#[derive(Debug, Default)]
pub(crate) struct Home(tokio::sync::RwLock<Option<Arc<Standing>>>);

impl Home {
    pub(crate) async fn settle<A: Actor>(&self, ctx: &Ctx<A>) -> Result<Arc<Standing>> {
        let mut held = self.0.write().await;
        let found = Arc::new(current_standing(ctx).await?);
        *held = Some(Arc::clone(&found));
        Ok(found)
    }

    pub(crate) async fn answer<A: Actor, F: Future<Output = Result<()>> + Send>(
        &self,
        ctx: &Ctx<A>,
        offered: Option<&[u8]>,
        restored: impl FnOnce(String) -> F + Send,
    ) -> Result<Option<HomeProbe>> {
        let mut held = self.0.write().await;
        let (place, mut stored) = (place(ctx), stored(ctx).await?);
        if let Some(raw) = offered {
            let chain = lineage(ctx, &place, &stored);
            let Some(taken) = accepted(trust(), &place, &stored, chain, enforced(), raw) else {
                return Ok(None);
            };
            if let Some(from) = restored_from(raw) {
                restored(from).await?;
            }
            keep(ctx, "certificate", &taken).await?;
            stored.certificate = Some(taken);
        }
        let facts = stored.facts(trust(), &place, lineage(ctx, &place, &stored), enforced());
        let certified = matches!(facts.paper, Paper::Own(_));
        if offered.is_some() || (certified && !seated(held.as_deref())) {
            *held = Some(Arc::new(standing(facts)));
        }
        let standing = held.as_deref().map_or("refused", Standing::name).to_owned();
        drop(held);
        Ok(Some(HomeProbe {
            format: "norn/home@1".to_owned(),
            actor_id: place.actor_id.clone(),
            namespace: place.namespace.clone(),
            standing,
            certified,
            adopted: !stored.quarantined
                && stored.source.is_some()
                && matches!(facts.pin, Pin::Named),
            enforced: enforced(),
            commits: commits(ctx).await?,
            paper: stored.held(),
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

async fn current_standing<A: Actor>(ctx: &Ctx<A>) -> Result<Standing> {
    let (place, stored) = (place(ctx), stored(ctx).await?);
    let chain = lineage(ctx, &place, &stored);
    Ok(standing(stored.facts(trust(), &place, chain, enforced())))
}

const fn seated(held: Option<&Standing>) -> bool {
    match held {
        Some(Standing::Main(_) | Standing::Preview) => true,
        Some(Standing::Uncertified(_) | Standing::Refused) | None => false,
    }
}

fn standing(facts: Facts) -> Standing {
    match seat(facts) {
        Seat::Main => Standing::Main(MainExecution(())),
        Seat::Uncertified => Standing::Uncertified(CertRetry(())),
        Seat::Preview => Standing::Preview,
        Seat::Refused => Standing::Refused,
    }
}

fn restored_from(raw: &[u8]) -> Option<String> {
    let order = serde_json::from_slice::<HomeMove>(raw).ok()?;
    let moved = order.replaces.deployment != order.certificate.deployment;
    (moved && order.certificate.world.is_none()).then_some(order.replaces.deployment)
}

fn offer(
    trust: &HomeTrust,
    held: Option<&HomeCertificate>,
    raw: &[u8],
) -> Option<(Offer, HomeCertificate)> {
    if let Ok(order) = serde_json::from_slice::<HomeMove>(raw) {
        return order
            .replaces(trust, held)
            .then_some((Offer::Move, order.certificate));
    }
    let certificate = serde_json::from_slice::<HomeCertificate>(raw).ok()?;
    let offer = match certificate.signer(trust)? {
        Signer::Current => Offer::Current,
        Signer::Previous => Offer::Previous,
    };
    Some((offer, certificate))
}

fn accepted(
    trust: Option<&HomeTrust>,
    place: &Place,
    current: &Stored,
    lineage: Lineage,
    enforced: bool,
    raw: &[u8],
) -> Option<String> {
    let known = trust?;
    let (offer, certificate) = offer(known, current.held().as_ref(), raw)?;
    let ours = matches!(certificate.paper(known, place), Paper::Own(_));
    let facts = current.facts(trust, place, lineage, enforced);
    if ours && admits(facts, offer) {
        written(&certificate).ok()
    } else {
        None
    }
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
    if !enforced() {
        return Ok(Err("certificates are not enforced here"));
    }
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

#[cfg(test)]
mod laws {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use anyhow::{Context as _, Result, anyhow, ensure};
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use ed25519_dalek::{Signer as _, SigningKey};
    use norn_api::scope::CellScope;
    use norn_cell::{CellError, ForkPin, LedgerHead};
    use rivet_envoy_protocol as protocol;
    use rivetkit::{BindParam, ColumnValue};
    use sqlite_embedded::database::{
        NativeDatabaseHandle as Connection, open_database_from_transport,
    };
    use sqlite_embedded::vfs::SqliteTransport;
    use tokio::sync::Mutex;

    use super::{
        CertRetry, HomeCertificate, HomeMove, HomeTrust, Kind, Lineage, MainExecution, Paper,
        Place, SCHEMA, Standing, Stored, accepted, read_home_row, seated,
    };

    const DEPLOYMENT: &str = "prod";
    const NAMESPACE: &str = "default";
    const MAIN_ACTOR: &str = "actor-main-1";
    const FORK_ACTOR: &str = "actor-fork-1";
    const WORLD: &str = "0123456789abcdef0123456789abcdef";
    const OTHER_WORLD: &str = "fedcba9876543210fedcba9876543210";

    #[derive(Clone, Copy)]
    enum ExistingCert {
        Missing,
        OwnCurrent,
        OwnPrevious,
        ForeignActor,
        ForeignDeployment,
        ForeignNamespace,
        ForeignScope,
        ForeignWorld,
        UntrustedKey,
        CorruptJson,
        CorruptBlob,
    }

    #[derive(Clone, Copy)]
    enum QuarantineCell {
        None,
        Text,
        CorruptInteger,
    }

    #[derive(Clone, Copy)]
    enum SourceCell {
        None,
        MainActor,
        CorruptBlob,
    }

    #[derive(Clone, Copy)]
    enum PinState {
        Absent,
        MatchingFork,
        OtherWorldFork,
        Corrupt,
    }

    #[derive(Clone, Copy)]
    enum IncomingCert {
        OwnCurrent,
        ForeignActor,
        WrongKind,
        BadSignature,
    }

    fn key(byte: u8) -> SigningKey {
        SigningKey::from_bytes(&[byte; 32])
    }

    fn test_trust(
        current: &SigningKey,
        previous: &SigningKey,
        enforced: bool,
    ) -> Result<HomeTrust> {
        let keys = format!(
            "{},{}",
            STANDARD.encode(current.verifying_key().to_bytes()),
            STANDARD.encode(previous.verifying_key().to_bytes())
        );
        HomeTrust::from_lookup(|name| match name {
            "NORN_HOME_DEPLOYMENT" => Some(DEPLOYMENT.to_owned()),
            "NORN_HOME_KEYS" => Some(keys.clone()),
            "NORN_HOME_ENFORCED" => Some(enforced.to_string()),
            _ => None,
        })?
        .context("test trust")
    }

    fn sign_cert(
        signer: &SigningKey,
        deployment: &str,
        namespace: &str,
        actor_id: &str,
        org_id: &str,
        environment_id: &str,
        world: Option<&str>,
    ) -> HomeCertificate {
        let mut cert = HomeCertificate {
            deployment: deployment.to_owned(),
            namespace: namespace.to_owned(),
            actor_id: actor_id.to_owned(),
            org_id: org_id.to_owned(),
            environment_id: environment_id.to_owned(),
            world: world.map(str::to_owned),
            signature: String::new(),
        };
        cert.signature = STANDARD.encode(signer.sign(&cert.message()).to_bytes());
        cert
    }

    fn scope() -> CellScope {
        CellScope {
            org_id: "org_demo".to_owned(),
            environment_id: "prod".to_owned(),
        }
    }

    fn place_for(kind: Kind) -> Place {
        match kind {
            Kind::Main => Place {
                namespace: NAMESPACE.to_owned(),
                actor_id: MAIN_ACTOR.to_owned(),
                scope: Some(scope()),
                world: None,
            },
            Kind::Fork => Place {
                namespace: NAMESPACE.to_owned(),
                actor_id: FORK_ACTOR.to_owned(),
                scope: Some(scope()),
                world: Some(WORLD.to_owned()),
            },
        }
    }

    fn fork_pin(world: &str) -> ForkPin {
        ForkPin {
            world: world.to_owned(),
            parent: "main".to_owned(),
            base: LedgerHead {
                seq: 3,
                commits: 3,
                hash: "h3".to_owned(),
            },
            main_horizon: 3,
        }
    }

    fn existing_column(
        kind: ExistingCert,
        place: &Place,
        current_key: &SigningKey,
        previous_key: &SigningKey,
        untrusted_key: &SigningKey,
    ) -> Result<ColumnValue> {
        let own = |signer: &SigningKey| {
            sign_cert(
                signer,
                DEPLOYMENT,
                &place.namespace,
                &place.actor_id,
                "org_demo",
                "prod",
                place.world.as_deref(),
            )
        };
        let encoded = |cert: &HomeCertificate| -> Result<ColumnValue> {
            Ok(ColumnValue::Text(serde_json::to_string(cert)?))
        };
        match kind {
            ExistingCert::Missing => Ok(ColumnValue::Null),
            ExistingCert::OwnCurrent => encoded(&own(current_key)),
            ExistingCert::OwnPrevious => encoded(&own(previous_key)),
            ExistingCert::ForeignActor => encoded(&sign_cert(
                current_key,
                DEPLOYMENT,
                &place.namespace,
                "actor-other",
                "org_demo",
                "prod",
                place.world.as_deref(),
            )),
            ExistingCert::ForeignDeployment => encoded(&sign_cert(
                current_key,
                "other-engine",
                &place.namespace,
                &place.actor_id,
                "org_demo",
                "prod",
                place.world.as_deref(),
            )),
            ExistingCert::ForeignNamespace => encoded(&sign_cert(
                current_key,
                DEPLOYMENT,
                "staging",
                &place.actor_id,
                "org_demo",
                "prod",
                place.world.as_deref(),
            )),
            ExistingCert::ForeignScope => encoded(&sign_cert(
                current_key,
                DEPLOYMENT,
                &place.namespace,
                &place.actor_id,
                "org_other",
                "prod",
                place.world.as_deref(),
            )),
            ExistingCert::ForeignWorld => {
                let wrong_world = if place.world.is_some() {
                    None
                } else {
                    Some(WORLD)
                };
                encoded(&sign_cert(
                    current_key,
                    DEPLOYMENT,
                    &place.namespace,
                    &place.actor_id,
                    "org_demo",
                    "prod",
                    wrong_world,
                ))
            }
            ExistingCert::UntrustedKey => encoded(&own(untrusted_key)),
            ExistingCert::CorruptJson => Ok(ColumnValue::Text("{not-json".to_owned())),
            ExistingCert::CorruptBlob => Ok(ColumnValue::Blob(vec![0xde, 0xad, 0xbe, 0xef])),
        }
    }

    fn incoming_cert(
        kind: IncomingCert,
        place: &Place,
        current_key: &SigningKey,
    ) -> HomeCertificate {
        match kind {
            IncomingCert::OwnCurrent => sign_cert(
                current_key,
                DEPLOYMENT,
                &place.namespace,
                &place.actor_id,
                "org_demo",
                "prod",
                place.world.as_deref(),
            ),
            IncomingCert::ForeignActor => sign_cert(
                current_key,
                DEPLOYMENT,
                &place.namespace,
                "actor-other",
                "org_demo",
                "prod",
                place.world.as_deref(),
            ),
            IncomingCert::WrongKind => {
                let flipped = if place.world.is_some() {
                    None
                } else {
                    Some(WORLD)
                };
                sign_cert(
                    current_key,
                    DEPLOYMENT,
                    &place.namespace,
                    &place.actor_id,
                    "org_demo",
                    "prod",
                    flipped,
                )
            }
            IncomingCert::BadSignature => {
                let mut cert = sign_cert(
                    current_key,
                    DEPLOYMENT,
                    &place.namespace,
                    &place.actor_id,
                    "org_demo",
                    "prod",
                    place.world.as_deref(),
                );
                cert.signature = STANDARD.encode([0_u8; 64]);
                cert
            }
        }
    }

    #[derive(Clone, Copy)]
    struct AcceptCase {
        place: Kind,
        existing: ExistingCert,
        quarantine: QuarantineCell,
        source: SourceCell,
        pin: PinState,
        chain: Lineage,
        enforced: bool,
        incoming: IncomingCert,
    }

    struct Fixtures {
        enforced: HomeTrust,
        unenforced: HomeTrust,
        main_place: Place,
        fork_place: Place,
        main_existing: Vec<ColumnValue>,
        fork_existing: Vec<ColumnValue>,
        main_incoming: Vec<HomeCertificate>,
        fork_incoming: Vec<HomeCertificate>,
    }

    impl Fixtures {
        fn build() -> Result<Self> {
            let current_key = key(1);
            let previous_key = key(2);
            let untrusted_key = key(3);
            let main_place = place_for(Kind::Main);
            let fork_place = place_for(Kind::Fork);
            let all_existing = [
                ExistingCert::Missing,
                ExistingCert::OwnCurrent,
                ExistingCert::OwnPrevious,
                ExistingCert::ForeignActor,
                ExistingCert::ForeignDeployment,
                ExistingCert::ForeignNamespace,
                ExistingCert::ForeignScope,
                ExistingCert::ForeignWorld,
                ExistingCert::UntrustedKey,
                ExistingCert::CorruptJson,
                ExistingCert::CorruptBlob,
            ];
            let all_incoming = [
                IncomingCert::OwnCurrent,
                IncomingCert::ForeignActor,
                IncomingCert::WrongKind,
                IncomingCert::BadSignature,
            ];
            let main_existing = all_existing
                .iter()
                .map(|&kind| {
                    existing_column(
                        kind,
                        &main_place,
                        &current_key,
                        &previous_key,
                        &untrusted_key,
                    )
                })
                .collect::<Result<Vec<_>>>()?;
            let fork_existing = all_existing
                .iter()
                .map(|&kind| {
                    existing_column(
                        kind,
                        &fork_place,
                        &current_key,
                        &previous_key,
                        &untrusted_key,
                    )
                })
                .collect::<Result<Vec<_>>>()?;
            let main_incoming = all_incoming
                .iter()
                .map(|&kind| incoming_cert(kind, &main_place, &current_key))
                .collect();
            let fork_incoming = all_incoming
                .iter()
                .map(|&kind| incoming_cert(kind, &fork_place, &current_key))
                .collect();
            Ok(Self {
                enforced: test_trust(&current_key, &previous_key, true)?,
                unenforced: test_trust(&current_key, &previous_key, false)?,
                main_place,
                fork_place,
                main_existing,
                fork_existing,
                main_incoming,
                fork_incoming,
            })
        }

        fn check(&self, case: AcceptCase) -> Result<()> {
            let trust = if case.enforced {
                &self.enforced
            } else {
                &self.unenforced
            };
            let (place, existing_cols, incoming_certs) = match case.place {
                Kind::Main => (&self.main_place, &self.main_existing, &self.main_incoming),
                Kind::Fork => (&self.fork_place, &self.fork_existing, &self.fork_incoming),
            };
            let existing_idx = match case.existing {
                ExistingCert::Missing => 0,
                ExistingCert::OwnCurrent => 1,
                ExistingCert::OwnPrevious => 2,
                ExistingCert::ForeignActor => 3,
                ExistingCert::ForeignDeployment => 4,
                ExistingCert::ForeignNamespace => 5,
                ExistingCert::ForeignScope => 6,
                ExistingCert::ForeignWorld => 7,
                ExistingCert::UntrustedKey => 8,
                ExistingCert::CorruptJson => 9,
                ExistingCert::CorruptBlob => 10,
            };
            let incoming_idx = match case.incoming {
                IncomingCert::OwnCurrent => 0,
                IncomingCert::ForeignActor => 1,
                IncomingCert::WrongKind => 2,
                IncomingCert::BadSignature => 3,
            };
            let row = vec![
                existing_cols
                    .get(existing_idx)
                    .context("existing column")?
                    .clone(),
                match case.source {
                    SourceCell::None => ColumnValue::Null,
                    SourceCell::MainActor => ColumnValue::Text(MAIN_ACTOR.to_owned()),
                    SourceCell::CorruptBlob => ColumnValue::Blob(vec![1, 2, 3]),
                },
                match case.quarantine {
                    QuarantineCell::None => ColumnValue::Null,
                    QuarantineCell::Text => ColumnValue::Text("stray".to_owned()),
                    QuarantineCell::CorruptInteger => ColumnValue::Integer(1),
                },
            ];
            let mut current = Stored::default();
            read_home_row(&row, &mut current);
            current.pinned = match case.pin {
                PinState::Absent => None,
                PinState::MatchingFork => Some(Ok(fork_pin(WORLD))),
                PinState::OtherWorldFork => Some(Ok(fork_pin(OTHER_WORLD))),
                PinState::Corrupt => Some(Err(CellError::Encoding("bad pin".to_owned()))),
            };
            let cert = incoming_certs.get(incoming_idx).context("incoming cert")?;
            let raw = serde_json::to_string(cert)?.into_bytes();
            let actual = accepted(
                Some(trust),
                place,
                &current,
                case.chain,
                case.enforced,
                &raw,
            )
            .is_some();
            let existing_allowed = matches!(
                case.existing,
                ExistingCert::Missing | ExistingCert::OwnCurrent | ExistingCert::OwnPrevious
            );
            let unquarantined = matches!(case.quarantine, QuarantineCell::None)
                && !matches!(case.source, SourceCell::CorruptBlob);
            let seat_matches = match case.place {
                Kind::Main => {
                    matches!(case.source, SourceCell::None)
                        && matches!(case.pin, PinState::Absent)
                        && case.chain == Lineage::Origin
                }
                Kind::Fork => {
                    matches!(case.pin, PinState::MatchingFork) && case.chain == Lineage::Source
                }
            };
            let expected = matches!(case.incoming, IncomingCert::OwnCurrent)
                && existing_allowed
                && unquarantined
                && seat_matches;
            ensure!(
                actual == expected,
                "place={:?} actual={actual} expected={expected}",
                case.place
            );
            Ok(())
        }
    }

    fn accept_cases() -> Vec<AcceptCase> {
        let all_existing = [
            ExistingCert::Missing,
            ExistingCert::OwnCurrent,
            ExistingCert::OwnPrevious,
            ExistingCert::ForeignActor,
            ExistingCert::ForeignDeployment,
            ExistingCert::ForeignNamespace,
            ExistingCert::ForeignScope,
            ExistingCert::ForeignWorld,
            ExistingCert::UntrustedKey,
            ExistingCert::CorruptJson,
            ExistingCert::CorruptBlob,
        ];
        let all_incoming = [
            IncomingCert::OwnCurrent,
            IncomingCert::ForeignActor,
            IncomingCert::WrongKind,
            IncomingCert::BadSignature,
        ];
        let mut cases = Vec::new();
        for place in [Kind::Main, Kind::Fork] {
            let (default_source, default_pin, default_chain) = match place {
                Kind::Main => (SourceCell::None, PinState::Absent, Lineage::Origin),
                Kind::Fork => (
                    SourceCell::MainActor,
                    PinState::MatchingFork,
                    Lineage::Source,
                ),
            };
            for existing in all_existing {
                for enforced in [false, true] {
                    for incoming in all_incoming {
                        cases.push(AcceptCase {
                            place,
                            existing,
                            quarantine: QuarantineCell::None,
                            source: default_source,
                            pin: default_pin,
                            chain: default_chain,
                            enforced,
                            incoming,
                        });
                    }
                }
            }
            for existing in [
                ExistingCert::Missing,
                ExistingCert::OwnCurrent,
                ExistingCert::OwnPrevious,
                ExistingCert::ForeignActor,
                ExistingCert::CorruptJson,
                ExistingCert::CorruptBlob,
            ] {
                for quarantine in [
                    QuarantineCell::None,
                    QuarantineCell::Text,
                    QuarantineCell::CorruptInteger,
                ] {
                    for source in [
                        SourceCell::None,
                        SourceCell::MainActor,
                        SourceCell::CorruptBlob,
                    ] {
                        for pin in [
                            PinState::Absent,
                            PinState::MatchingFork,
                            PinState::OtherWorldFork,
                            PinState::Corrupt,
                        ] {
                            for chain in [Lineage::Origin, Lineage::Source, Lineage::Other] {
                                if matches!(source, SourceCell::MainActor)
                                    && chain == Lineage::Origin
                                {
                                    continue;
                                }
                                cases.push(AcceptCase {
                                    place,
                                    existing,
                                    quarantine,
                                    source,
                                    pin,
                                    chain,
                                    enforced: true,
                                    incoming: IncomingCert::OwnCurrent,
                                });
                            }
                        }
                    }
                }
            }
        }
        cases
    }

    #[test]
    fn accept_refuses_foreign_quarantined_corrupt_and_forked_stores_and_allows_missing_or_own_rotation()
    -> Result<()> {
        let fixtures = Fixtures::build()?;
        crate::check_oracle(accept_cases(), |case| fixtures.check(case))
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Flaw {
        None,
        PreviousKey,
        UnknownKey,
        InnerPreviousKey,
        InnerOtherActor,
        OtherText,
        NoSignature,
    }

    fn move_order(
        held: &HomeCertificate,
        place: &Place,
        flaw: Flaw,
        (current, previous, unknown): (&SigningKey, &SigningKey, &SigningKey),
    ) -> Result<Vec<u8>> {
        let inner = if flaw == Flaw::InnerPreviousKey {
            previous
        } else {
            current
        };
        let actor = if flaw == Flaw::InnerOtherActor {
            "actor-other"
        } else {
            place.actor_id.as_str()
        };
        let mut replaces = held.clone();
        if flaw == Flaw::OtherText {
            replaces.deployment.push('x');
        }
        let mut order = HomeMove {
            replaces,
            certificate: sign_cert(
                inner,
                DEPLOYMENT,
                &place.namespace,
                actor,
                "org_demo",
                "prod",
                place.world.as_deref(),
            ),
            signature: String::new(),
        };
        let outer = match flaw {
            Flaw::PreviousKey => previous,
            Flaw::UnknownKey => unknown,
            Flaw::None
            | Flaw::InnerPreviousKey
            | Flaw::InnerOtherActor
            | Flaw::OtherText
            | Flaw::NoSignature => current,
        };
        if flaw != Flaw::NoSignature {
            order.signature = STANDARD.encode(outer.sign(&order.message()).to_bytes());
        }
        Ok(serde_json::to_string(&order)?.into_bytes())
    }

    fn check_move(kind: Kind, existing: ExistingCert, flaw: Flaw, enforced: bool) -> Result<()> {
        let (current, previous, unknown) = (key(1), key(2), key(3));
        let trust = test_trust(&current, &previous, enforced)?;
        let place = place_for(kind);
        let (chain, pinned) = match kind {
            Kind::Main => (Lineage::Origin, None),
            Kind::Fork => (Lineage::Source, Some(Ok(fork_pin(WORLD)))),
        };
        let mut stored = Stored {
            pinned,
            ..Stored::default()
        };
        let cell = existing_column(existing, &place, &current, &previous, &unknown)?;
        read_home_row(&[cell], &mut stored);
        let held = stored.held().unwrap_or_else(|| {
            sign_cert(
                &unknown,
                DEPLOYMENT,
                &place.namespace,
                &place.actor_id,
                "org_demo",
                "prod",
                place.world.as_deref(),
            )
        });
        let raw = move_order(&held, &place, flaw, (&current, &previous, &unknown))?;
        let taken = accepted(Some(&trust), &place, &stored, chain, enforced, &raw);
        let displaced = matches!(
            existing,
            ExistingCert::ForeignDeployment | ExistingCert::UntrustedKey
        );
        ensure!(taken.is_some() == (displaced && flaw == Flaw::None));
        let old_key = serde_json::to_string(&sign_cert(
            &previous,
            DEPLOYMENT,
            &place.namespace,
            &place.actor_id,
            "org_demo",
            "prod",
            place.world.as_deref(),
        ))?
        .into_bytes();
        let by_old_key = accepted(Some(&trust), &place, &stored, chain, enforced, &old_key);
        ensure!(by_old_key.is_some() == matches!(existing, ExistingCert::Missing));
        if let Some(taken) = taken {
            stored.certificate = Some(taken);
            ensure!(stored.paper_with(Some(&trust), &place) == Paper::Own(kind));
            ensure!(accepted(Some(&trust), &place, &stored, chain, enforced, &raw).is_none());
        }
        Ok(())
    }

    #[test]
    fn only_an_exact_order_by_the_current_key_rehomes_a_displaced_store_once() -> Result<()> {
        let flaws = [
            Flaw::PreviousKey,
            Flaw::UnknownKey,
            Flaw::InnerPreviousKey,
            Flaw::InnerOtherActor,
            Flaw::OtherText,
            Flaw::NoSignature,
        ];
        let held = [
            ExistingCert::Missing,
            ExistingCert::OwnCurrent,
            ExistingCert::OwnPrevious,
            ExistingCert::ForeignActor,
            ExistingCert::ForeignDeployment,
            ExistingCert::ForeignNamespace,
            ExistingCert::ForeignScope,
            ExistingCert::ForeignWorld,
            ExistingCert::UntrustedKey,
            ExistingCert::CorruptJson,
            ExistingCert::CorruptBlob,
        ];
        let mut cases = Vec::new();
        for kind in [Kind::Main, Kind::Fork] {
            cases.extend(held.map(|existing| (kind, existing, Flaw::None, true)));
            for existing in [ExistingCert::ForeignDeployment, ExistingCert::UntrustedKey] {
                cases.push((kind, existing, Flaw::None, false));
                cases.extend(flaws.map(|flaw| (kind, existing, flaw, true)));
            }
        }
        crate::check_oracle(cases, |(kind, existing, flaw, on)| {
            check_move(kind, existing, flaw, on)
        })
    }

    #[test]
    fn a_saved_certificate_ends_every_standing_that_waits_for_one() -> Result<()> {
        let main = Standing::Main(MainExecution(()));
        let waiting = Standing::Uncertified(CertRetry(()));
        let held = [
            (Some(&main), true),
            (Some(&Standing::Preview), true),
            (Some(&waiting), false),
            (Some(&Standing::Refused), false),
            (None, false),
        ];
        crate::check_oracle(held, |(standing, done)| {
            ensure!(seated(standing) == done, "{standing:?}");
            Ok(())
        })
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
            format!("home-test-{}", NEXT.fetch_add(1, Ordering::Relaxed)),
            1,
            tokio::runtime::Handle::current(),
            None,
        )
        .await
    }

    #[derive(Clone, Copy)]
    enum SqlCase {
        FreshMain,
        RotateOwnMain,
        RefuseForeignMain,
        RefuseQuarantinedMain,
        RefuseCorruptJsonMain,
        RefuseCorruptBlobMain,
        RefuseForkSourceAsMain,
        CertifyAdoptedFork,
    }

    async fn seed_sql_case(
        db: &Connection,
        case: SqlCase,
        current_key: &SigningKey,
        previous_key: &SigningKey,
    ) -> Result<(Place, Lineage, Option<Result<ForkPin, CellError>>, bool)> {
        let insert = "INSERT INTO _norn_host_home (id, certificate) VALUES (1, ?1)";
        match case {
            SqlCase::FreshMain => Ok((place_for(Kind::Main), Lineage::Origin, None, true)),
            SqlCase::RotateOwnMain => {
                let place = place_for(Kind::Main);
                let old = serde_json::to_string(&sign_cert(
                    previous_key,
                    DEPLOYMENT,
                    &place.namespace,
                    &place.actor_id,
                    "org_demo",
                    "prod",
                    None,
                ))?;
                db.run(insert.to_owned(), Some(vec![BindParam::Text(old)]))
                    .await?;
                Ok((place, Lineage::Origin, None, true))
            }
            SqlCase::RefuseForeignMain => {
                let foreign = serde_json::to_string(&sign_cert(
                    current_key,
                    DEPLOYMENT,
                    NAMESPACE,
                    "actor-prod-original",
                    "org_demo",
                    "prod",
                    None,
                ))?;
                db.run(insert.to_owned(), Some(vec![BindParam::Text(foreign)]))
                    .await?;
                Ok((place_for(Kind::Main), Lineage::Origin, None, false))
            }
            SqlCase::RefuseQuarantinedMain => {
                db.run(
                    "INSERT INTO _norn_host_home (id, quarantine) VALUES (1, ?1)".to_owned(),
                    Some(vec![BindParam::Text("unasked".to_owned())]),
                )
                .await?;
                Ok((place_for(Kind::Main), Lineage::Origin, None, false))
            }
            SqlCase::RefuseCorruptJsonMain => {
                db.run(
                    insert.to_owned(),
                    Some(vec![BindParam::Text("{broken".to_owned())]),
                )
                .await?;
                Ok((place_for(Kind::Main), Lineage::Origin, None, false))
            }
            SqlCase::RefuseCorruptBlobMain => {
                db.run(
                    insert.to_owned(),
                    Some(vec![BindParam::Blob(vec![0xff, 0xfe, 0x00])]),
                )
                .await?;
                Ok((place_for(Kind::Main), Lineage::Origin, None, false))
            }
            SqlCase::RefuseForkSourceAsMain => {
                db.run(
                    "INSERT INTO _norn_host_home (id, source) VALUES (1, ?1)".to_owned(),
                    Some(vec![BindParam::Text(MAIN_ACTOR.to_owned())]),
                )
                .await?;
                Ok((place_for(Kind::Main), Lineage::Other, None, false))
            }
            SqlCase::CertifyAdoptedFork => {
                db.run(
                    "INSERT INTO _norn_host_home (id, source) VALUES (1, ?1)".to_owned(),
                    Some(vec![BindParam::Text(MAIN_ACTOR.to_owned())]),
                )
                .await?;
                Ok((
                    place_for(Kind::Fork),
                    Lineage::Source,
                    Some(Ok(fork_pin(WORLD))),
                    true,
                ))
            }
        }
    }

    async fn run_sql_case(
        case: SqlCase,
        trust: &HomeTrust,
        current_key: &SigningKey,
        previous_key: &SigningKey,
    ) -> Result<()> {
        let db = open_memory_db().await?;
        db.exec(SCHEMA.to_owned()).await?;
        let (place, chain, pin, expected_accept) =
            seed_sql_case(&db, case, current_key, previous_key).await?;
        let select = "SELECT certificate, source, quarantine FROM _norn_host_home";
        let before = db.query(select.to_owned(), None).await?.rows;
        let mut current = Stored {
            pinned: pin,
            ..Stored::default()
        };
        if let Some(row) = before.first() {
            read_home_row(row, &mut current);
        }
        let incoming = sign_cert(
            current_key,
            DEPLOYMENT,
            &place.namespace,
            &place.actor_id,
            "org_demo",
            "prod",
            place.world.as_deref(),
        );
        let incoming_json = serde_json::to_string(&incoming)?;
        let taken = accepted(
            Some(trust),
            &place,
            &current,
            chain,
            true,
            incoming_json.as_bytes(),
        );
        ensure!(taken.is_some() == expected_accept);
        if taken.is_some() {
            db.run(
                "INSERT INTO _norn_host_home (id, certificate) VALUES (1, ?1) ON CONFLICT (id) DO UPDATE SET certificate = excluded.certificate".to_owned(),
                Some(vec![BindParam::Text(incoming_json.clone())]),
            )
            .await?;
        }
        let after = db.query(select.to_owned(), None).await?.rows;
        if expected_accept {
            let row = after.first().context("stored row")?;
            let mut saved = Stored::default();
            read_home_row(row, &mut saved);
            ensure!(saved.certificate.as_deref() == Some(incoming_json.as_str()));
            let expected_paper = if place.world.is_some() {
                ensure!(saved.source.as_deref() == Some(MAIN_ACTOR));
                Paper::Own(Kind::Fork)
            } else {
                ensure!(saved.source.is_none());
                Paper::Own(Kind::Main)
            };
            ensure!(saved.paper_with(Some(trust), &place) == expected_paper);
        } else {
            ensure!(after == before);
        }
        Ok(())
    }

    #[test]
    fn home_table_persistence_preserves_refused_rows_and_writes_accepted_certificates() -> Result<()>
    {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let current_key = key(11);
        let previous_key = key(12);
        let trust = test_trust(&current_key, &previous_key, true)?;
        let cases = [
            SqlCase::FreshMain,
            SqlCase::RotateOwnMain,
            SqlCase::RefuseForeignMain,
            SqlCase::RefuseQuarantinedMain,
            SqlCase::RefuseCorruptJsonMain,
            SqlCase::RefuseCorruptBlobMain,
            SqlCase::RefuseForkSourceAsMain,
            SqlCase::CertifyAdoptedFork,
        ];
        crate::check_oracle(cases, |case| {
            runtime.block_on(run_sql_case(case, &trust, &current_key, &previous_key))
        })
    }
}
