use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer as _, SigningKey};
use http::{HeaderMap, Method, StatusCode};
use norn_api::scope::CellScope;
use rivetkit::client::{Client, ClientConfig, GetOptions};
use rivetkit_shared_types::actor_key::slash;
use rivetkit_shared_types::endpoint::{is_local_engine_endpoint, parse_endpoint_auth};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;
use tokio::time::Instant;

use crate::actor::{CELL_ACTOR, cell_key, now_ms};
use crate::agent_actor::AGENT_ACTOR;
use crate::config::parse_scope_pair;
use crate::fork_core::{Asked, Stage, Step, Tidy, Touch, may_rest, tidy};
use crate::fork_registry::{FORKS_PATH, ForkAnswer, ForkList, ForkOrder, ForkRecord};
use crate::home::{FORK_SEGMENT, HOME_PATH, HomeCertificate, HomeProbe, is_world, written};

const PATIENCE: Duration = Duration::from_secs(90);
const PAUSE: Duration = Duration::from_millis(250);
const ENGINE_TIMEOUT: Duration = Duration::from_secs(40);
const ONE_CELL: Duration = Duration::from_secs(10);
const PAGE: usize = 100;
const SETTINGS_BYTES: usize = 64 * 1024;
const ASK_AGAIN_MS: u64 = 600_000;

#[doc = "`pub struct HomeSigner`"]
pub struct HomeSigner {
    deployment: String,
    key: SigningKey,
}

impl fmt::Debug for HomeSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HomeSigner")
            .field("deployment", &self.deployment)
            .finish_non_exhaustive()
    }
}

impl HomeSigner {
    #[doc = "`pub fn new(deployment: String, secret: &str) -> Result<Self>`\n\n# Errors\n\n`Result<Self>`"]
    pub fn new(deployment: String, secret: &str) -> Result<Self> {
        ensure!(!deployment.trim().is_empty(), "the deployment has no name");
        let secret: [u8; 32] = STANDARD
            .decode(secret.trim())
            .ok()
            .and_then(|bytes| bytes.try_into().ok())
            .context("the home signing key is 32 bytes in base64")?;
        Ok(Self {
            deployment,
            key: SigningKey::from_bytes(&secret),
        })
    }

    #[must_use]
    #[doc = "`pub fn public_key(&self) -> String`"]
    pub fn public_key(&self) -> String {
        STANDARD.encode(self.key.verifying_key().to_bytes())
    }

    fn sign(&self, message: &[u8]) -> String {
        STANDARD.encode(self.key.sign(message).to_bytes())
    }

    fn certificate(
        &self,
        namespace: &str,
        actor_id: &str,
        scope: &CellScope,
        world: Option<&str>,
    ) -> HomeCertificate {
        let mut paper = HomeCertificate {
            deployment: self.deployment.clone(),
            namespace: namespace.to_owned(),
            actor_id: actor_id.to_owned(),
            org_id: scope.org_id.clone(),
            environment_id: scope.environment_id.clone(),
            world: world.map(str::to_owned),
            signature: String::new(),
        };
        paper.signature = self.sign(&paper.message());
        paper
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[doc = "`pub struct HostSettings`"]
pub struct HostSettings {
    endpoint: String,
    namespace: Option<String>,
    token: Option<String>,
    deployment: String,
    signing_key: String,
    ask_again_ms: Option<u64>,
}

impl fmt::Debug for HostSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HostSettings")
            .field("namespace", &self.namespace)
            .field("deployment", &self.deployment)
            .finish_non_exhaustive()
    }
}

impl HostSettings {
    #[doc = "`pub fn read(path: &str) -> Result<Self>`\n\n# Errors\n\n`Result<Self>`"]
    pub fn read(path: &str) -> Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("read {path}"))?;
        if !crate::seat_core::fits(text.len(), SETTINGS_BYTES) {
            bail!("{path} is too long for a settings file");
        }
        serde_json::from_str(&text).with_context(|| format!("{path} is not a settings file"))
    }

    #[doc = "`pub fn signer(&self) -> Result<HomeSigner>`\n\n# Errors\n\n`Result<HomeSigner>`"]
    pub fn signer(&self) -> Result<HomeSigner> {
        HomeSigner::new(self.deployment.clone(), &self.signing_key)
    }

    #[must_use]
    #[doc = "`pub fn known(&self) -> Known`"]
    pub fn known(&self) -> Known {
        self.ask_again_ms
            .map_or_else(Known::default, Known::asking_every)
    }

    #[doc = "`pub fn host(self) -> Result<RivetForkHost>`\n\n# Errors\n\n`Result<RivetForkHost>`"]
    pub fn host(self) -> Result<RivetForkHost> {
        let signer = self.signer()?;
        RivetForkHost::connect(&self.endpoint, self.namespace, self.token, signer)
    }
}

#[derive(Debug, Clone)]
#[doc = "`pub struct ForkRequest`"]
pub struct ForkRequest {
    #[doc = "`pub scope: CellScope`"]
    pub scope: CellScope,
    #[doc = "`pub world: String`"]
    pub world: String,
    #[doc = "`pub creator: String`"]
    pub creator: String,
    #[doc = "`pub keep_until_ms: Option<u64>`"]
    pub keep_until_ms: Option<u64>,
}

#[async_trait::async_trait]
#[doc = "`pub trait ForkHost`"]
pub trait ForkHost {
    #[doc = "`async fn fork(&self, request: &ForkRequest) -> Result<ForkRecord>`\n\n# Errors\n\n`Result<ForkRecord>`"]
    async fn fork(&self, request: &ForkRequest) -> Result<ForkRecord>;
    #[doc = "`async fn status(&self, scope: &CellScope) -> Result<Vec<ForkRecord>>`\n\n# Errors\n\n`Result<Vec<ForkRecord>>`"]
    async fn status(&self, scope: &CellScope) -> Result<Vec<ForkRecord>>;
    #[doc = "`async fn discard(&self, scope: &CellScope, world: &str) -> Result<Option<ForkRecord>>`\n\n# Errors\n\n`Result<Option<ForkRecord>>`"]
    async fn discard(&self, scope: &CellScope, world: &str) -> Result<Option<ForkRecord>>;
}

#[derive(Debug)]
#[doc = "`pub struct Known`"]
pub struct Known {
    certified: BTreeSet<String>,
    settled: BTreeMap<String, Settled>,
    reported: BTreeSet<String>,
    every_ms: u64,
}

impl Default for Known {
    fn default() -> Self {
        Self::asking_every(ASK_AGAIN_MS)
    }
}

impl Known {
    #[must_use]
    #[doc = "`pub const fn asking_every(every_ms: u64) -> Self`"]
    pub const fn asking_every(every_ms: u64) -> Self {
        Self {
            certified: BTreeSet::new(),
            settled: BTreeMap::new(),
            reported: BTreeSet::new(),
            every_ms,
        }
    }
}

#[derive(Debug)]
struct Settled {
    present: BTreeSet<String>,
    asked: Asked,
}

#[derive(Debug, Default)]
#[doc = "`pub struct Swept`"]
pub struct Swept {
    #[doc = "`pub certified: Vec<String>`"]
    pub certified: Vec<String>,
    #[doc = "`pub finished: Vec<String>`"]
    pub finished: Vec<String>,
    #[doc = "`pub unasked: Vec<String>`"]
    pub unasked: Vec<String>,
    #[doc = "`pub orphaned: Vec<String>`"]
    pub orphaned: Vec<String>,
    #[doc = "`pub lost: Vec<String>`"]
    pub lost: Vec<String>,
    #[doc = "`pub failed: Vec<String>`"]
    pub failed: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct Found {
    actor_id: String,
    #[serde(default)]
    key: String,
    forked_from: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Listed {
    actors: Vec<Found>,
    pagination: Option<Pagination>,
}

#[derive(Debug, Deserialize)]
struct Pagination {
    cursor: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct EngineError {
    group: String,
    code: String,
}

enum Address {
    Main(CellScope),
    Fork(CellScope, String),
}

#[doc = "`pub struct RivetForkHost`"]
pub struct RivetForkHost {
    client: Client,
    engine: reqwest::Client,
    endpoint: String,
    namespace: String,
    token: Option<String>,
    signer: HomeSigner,
}

impl fmt::Debug for RivetForkHost {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RivetForkHost")
            .field("namespace", &self.namespace)
            .field("signer", &self.signer)
            .finish_non_exhaustive()
    }
}

impl RivetForkHost {
    #[doc = "`pub fn connect(endpoint: &str, namespace: Option<String>, token: Option<String>, signer: HomeSigner) -> Result<Self>`\n\n# Errors\n\n`Result<Self>`"]
    pub fn connect(
        endpoint: &str,
        namespace: Option<String>,
        token: Option<String>,
        signer: HomeSigner,
    ) -> Result<Self> {
        let parsed = parse_endpoint_auth(endpoint)?;
        let namespace = parsed
            .namespace
            .or(namespace)
            .unwrap_or_else(|| "default".to_owned());
        let token = parsed
            .token
            .or(token)
            .or_else(|| is_local_engine_endpoint(&parsed.endpoint).then(|| "default".to_owned()));
        let client = Client::new(
            ClientConfig::new(parsed.endpoint.clone())
                .namespace(namespace.clone())
                .token_opt(token.clone()),
        );
        let engine = reqwest::Client::builder()
            .timeout(ENGINE_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            client,
            engine,
            endpoint: parsed.endpoint.trim_end_matches('/').to_owned(),
            namespace,
            token,
            signer,
        })
    }

    async fn touch(
        &self,
        touch: Touch,
        actor: Option<&Found>,
        query: &[(&str, &str)],
        copy_key: Option<&str>,
    ) -> Result<reqwest::Response> {
        let copied = actor.is_some_and(|actor| actor.forked_from.is_some());
        if !crate::fork_core::may_touch(touch, copied) {
            bail!("the host never copies a fork or destroys a home");
        }
        let id = actor.map(|actor| actor.actor_id.as_str());
        let (method, path) = match (touch, id) {
            (Touch::List, _) => (Method::GET, "/actors".to_owned()),
            (Touch::Copy, Some(id)) => (Method::POST, format!("/actors/{id}/fork")),
            (Touch::Destroy, Some(id)) => (Method::DELETE, format!("/actors/{id}")),
            (Touch::Copy | Touch::Destroy, None) => bail!("no actor was named"),
        };
        let mut address = reqwest::Url::parse(&format!("{}{path}", self.endpoint))?;
        address
            .query_pairs_mut()
            .append_pair("namespace", &self.namespace);
        address.query_pairs_mut().extend_pairs(query);
        let mut call = self.engine.request(method, address);
        if let Some(key) = copy_key {
            call = call.json(&json!({ "key": key }));
        }
        if let Some(token) = &self.token {
            call = call.header("x-rivet-token", token);
        }
        Ok(call.send().await?)
    }

    async fn page(&self, query: &[(&str, &str)]) -> Result<Listed> {
        let until = patience()?;
        loop {
            match self.touch(Touch::List, None, query, None).await {
                Ok(answered) if answered.status().is_success() => {
                    return Ok(answered.json().await?);
                }
                Ok(refused) if !refused.status().is_server_error() => {
                    bail!("the engine refused to list actors: {}", refused.status())
                }
                Ok(busy) if Instant::now() >= until => {
                    bail!(
                        "the engine stayed too busy to list actors: {}",
                        busy.status()
                    )
                }
                Err(error) if Instant::now() >= until => return Err(error),
                Ok(_) | Err(_) => tokio::time::sleep(PAUSE).await,
            }
        }
    }

    async fn find(&self, parts: &[&str]) -> Result<Option<Found>> {
        let key = slash::serialize(parts);
        let listed = self
            .page(&[("name", CELL_ACTOR), ("key", key.as_str())])
            .await?;
        Ok(listed.actors.into_iter().find(|actor| actor.key == key))
    }

    async fn every(&self, name: &str) -> Result<Vec<Found>> {
        let limit = PAGE.to_string();
        let mut all = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut query = vec![("name", name), ("limit", limit.as_str())];
            if let Some(after) = cursor.as_deref() {
                query.push(("cursor", after));
            }
            let listed = self.page(&query).await?;
            all.extend(listed.actors);
            match listed.pagination.and_then(|page| page.cursor) {
                Some(next) if cursor.as_ref() != Some(&next) => cursor = Some(next),
                Some(_) | None => return Ok(all),
            }
        }
    }

    async fn main_of(&self, scope: &CellScope) -> Result<Found> {
        let key = cell_key(scope);
        let found = self
            .find(&[key.as_str()])
            .await?
            .context("this cell does not exist")?;
        ensure!(found.forked_from.is_none(), "this cell is itself a copy");
        Ok(found)
    }

    async fn ask<T: DeserializeOwned>(
        &self,
        (name, actor_id): (&str, &str),
        path: &str,
        body: Option<String>,
    ) -> Result<T> {
        let handle = self
            .client
            .get_for_id(name, actor_id, GetOptions::default())?;
        let method = if body.is_some() {
            Method::POST
        } else {
            Method::GET
        };
        let answered = handle
            .fetch(path, method, HeaderMap::new(), body.map(Into::into))
            .await?;
        let status = answered.status();
        let text = answered.text().await?;
        ensure!(status.is_success(), "the cell answered {status}: {text}");
        Ok(serde_json::from_str(&text)?)
    }

    async fn order(
        &self,
        main: &Found,
        step: Step,
        request: &ForkRequest,
        fork: Option<&Found>,
    ) -> Result<ForkRecord> {
        let mut order = ForkOrder {
            deployment: self.signer.deployment.clone(),
            namespace: self.namespace.clone(),
            source_actor_id: main.actor_id.clone(),
            world: request.world.clone(),
            step,
            creator: request.creator.clone(),
            fork_actor_id: fork.map(|found| found.actor_id.clone()),
            keep_until_ms: request.keep_until_ms,
            signature: String::new(),
        };
        order.signature = self.signer.sign(&order.message());
        let answer: ForkAnswer = self
            .ask(
                (CELL_ACTOR, &main.actor_id),
                FORKS_PATH,
                Some(written(&order)?),
            )
            .await?;
        Ok(answer.fork)
    }

    async fn copy(&self, main: &Found, parts: &[&str]) -> Result<Found> {
        let until = patience()?;
        loop {
            if let Some(found) = self.find(parts).await? {
                return Ok(found);
            }
            let asked = self
                .touch(Touch::Copy, Some(main), &[], Some(&slash::serialize(parts)))
                .await;
            if let Ok(answered) = asked
                && !answered.status().is_success()
            {
                let error: EngineError = answered.json().await.unwrap_or_default();
                if matches!(
                    (error.group.as_str(), error.code.as_str()),
                    (
                        "actor",
                        "fork_failed" | "fork_too_deep" | "not_found" | "invalid_input"
                    )
                ) {
                    bail!("the engine refused the fork: {}", error.code);
                }
            }
            if let Some(found) = self.find(parts).await? {
                return Ok(found);
            }
            ensure!(
                Instant::now() < until,
                "the engine did not make the fork in time"
            );
            tokio::time::sleep(PAUSE).await;
        }
    }

    async fn probe(&self, name: &str, actor_id: &str) -> Result<HomeProbe> {
        let until = patience()?;
        loop {
            match self
                .ask::<HomeProbe>((name, actor_id), HOME_PATH, None)
                .await
            {
                Ok(probe) if probe.actor_id == actor_id && probe.namespace == self.namespace => {
                    return Ok(probe);
                }
                Ok(_other) => bail!("another cell answered for this one"),
                Err(error) if Instant::now() >= until => return Err(error),
                Err(_waking) => tokio::time::sleep(PAUSE).await,
            }
        }
    }

    async fn certify(
        &self,
        name: &str,
        actor_id: &str,
        scope: &CellScope,
        world: Option<&str>,
    ) -> Result<()> {
        let paper = self
            .signer
            .certificate(&self.namespace, actor_id, scope, world);
        let after: HomeProbe = self
            .ask((name, actor_id), HOME_PATH, Some(written(&paper)?))
            .await?;
        let due = if world.is_some() { "preview" } else { "main" };
        ensure!(
            after.certified && after.standing == due,
            "the cell took its certificate but stands as {}",
            after.standing
        );
        Ok(())
    }

    async fn destroy(&self, parts: &[&str]) -> Result<()> {
        let until = patience()?;
        while let Some(found) = self.find(parts).await? {
            let answered = self.touch(Touch::Destroy, Some(&found), &[], None).await?;
            let status = answered.status();
            ensure!(
                status.is_success() || status == StatusCode::NOT_FOUND || status.is_server_error(),
                "the engine refused to destroy the fork: {status}"
            );
            ensure!(Instant::now() < until, "the fork was not destroyed in time");
            tokio::time::sleep(PAUSE).await;
        }
        Ok(())
    }

    async fn destroy_orphan(&self, parts: &[&str]) -> Result<()> {
        let key = slash::serialize(parts);
        let cells = self.every(CELL_ACTOR).await?;
        let fork = cells
            .iter()
            .find(|cell| cell.key == key)
            .context("there is no such fork")?;
        ensure!(
            orphaned(fork, &ids(&cells)),
            "the cell this copy came from still exists and has no such fork"
        );
        self.destroy(parts).await
    }

    #[doc = "`pub async fn sweep(&self, known: &mut Known) -> Result<Swept>`\n\n# Errors\n\n`Result<Swept>`"]
    pub async fn sweep(&self, known: &mut Known) -> Result<Swept> {
        let mut swept = Swept::default();
        let cells = self.every(CELL_ACTOR).await?;
        let agents = self.every(AGENT_ACTOR).await?;
        let named = cells
            .iter()
            .map(|cell| (CELL_ACTOR, cell))
            .chain(agents.iter().map(|agent| (AGENT_ACTOR, agent)));
        for (name, actor) in named {
            let (Some(Address::Main(scope)), None) = (address(&actor.key), &actor.forked_from)
            else {
                continue;
            };
            if known.certified.contains(&actor.actor_id) {
                continue;
            }
            let asked = self.keep_certified(name, actor, &scope);
            match tokio::time::timeout(ONE_CELL, asked)
                .await
                .unwrap_or_else(|_late| Err(anyhow!("the cell did not answer in time")))
            {
                Ok(issued) => {
                    known.certified.insert(actor.actor_id.clone());
                    if issued {
                        swept.certified.push(actor.key.clone());
                    }
                }
                Err(error) => swept.failed.push(format!("{}: {error:#}", actor.key)),
            }
        }
        for (name, actors) in [(CELL_ACTOR, &cells), (AGENT_ACTOR, &agents)] {
            report_strays(name, actors, known, &mut swept);
        }
        for main in &cells {
            let (Some(Address::Main(scope)), None) = (address(&main.key), &main.forked_from) else {
                continue;
            };
            let present = forks_of(&scope, &cells);
            if known
                .settled
                .get(&main.actor_id)
                .is_some_and(|last| may_rest(last.asked, last.present == present, now_ms()))
            {
                continue;
            }
            known.settled.remove(&main.actor_id);
            match self
                .tidy_forks(&scope, present, known.every_ms, &mut swept)
                .await
            {
                Ok(Some(settled)) => {
                    known.settled.insert(main.actor_id.clone(), settled);
                }
                Ok(None) => {}
                Err(error) => swept.failed.push(format!("{}: {error:#}", main.key)),
            }
        }
        Ok(swept)
    }

    async fn keep_certified(&self, name: &str, actor: &Found, scope: &CellScope) -> Result<bool> {
        let probe = self.probe(name, &actor.actor_id).await?;
        if probe.certified && probe.standing == "main" {
            return Ok(false);
        }
        self.certify(name, &actor.actor_id, scope, None).await?;
        Ok(true)
    }

    async fn tidy_forks(
        &self,
        scope: &CellScope,
        present: BTreeSet<String>,
        every_ms: u64,
        swept: &mut Swept,
    ) -> Result<Option<Settled>> {
        let at_ms = now_ms();
        let held = self.status(scope).await?;
        let home = cell_key(scope);
        for world in &present {
            if !held.iter().any(|fork| &fork.world == world) {
                swept.unasked.push(format!("{home}#{world}"));
            }
        }
        let mut settled = true;
        let mut until_ms = None;
        for fork in held {
            let expired = fork.keep_until_ms.is_some_and(|until| until <= now_ms());
            let name = format!("{home}#{}", fork.world);
            let done = match tidy(fork.stage, present.contains(&fork.world), expired) {
                Tidy::Keep => {
                    if fork.stage == Stage::Ready {
                        until_ms = until_ms.into_iter().chain(fork.keep_until_ms).min();
                    }
                    continue;
                }
                Tidy::Lost => {
                    swept.lost.push(name);
                    continue;
                }
                Tidy::Resume => self.fork(&resumed(scope, &fork)).await.map(drop),
                Tidy::Discard => self.discard(scope, &fork.world).await.map(drop),
                Tidy::Destroy => self.destroy(&[&home, FORK_SEGMENT, &fork.world]).await,
            };
            settled = false;
            match done {
                Ok(()) => swept.finished.push(name),
                Err(error) => swept.failed.push(format!("{name}: {error:#}")),
            }
        }
        Ok(settled.then_some(Settled {
            present,
            asked: Asked {
                at_ms,
                every_ms,
                until_ms,
            },
        }))
    }
}

#[async_trait::async_trait]
impl ForkHost for RivetForkHost {
    async fn fork(&self, request: &ForkRequest) -> Result<ForkRecord> {
        ensure!(is_world(&request.world), "a fork is named by 32 hex digits");
        let home = cell_key(&request.scope);
        let parts = [home.as_str(), FORK_SEGMENT, request.world.as_str()];
        let main = self.main_of(&request.scope).await?;
        ensure!(
            self.probe(CELL_ACTOR, &main.actor_id).await?.enforced,
            "set NORN_HOME_ENFORCED=true on every runner before making forks"
        );
        let asked = self.order(&main, Step::Request, request, None).await?;
        if asked.stage == Stage::Ready {
            return Ok(asked);
        }
        let fork = self.copy(&main, &parts).await?;
        let probe = self.probe(CELL_ACTOR, &fork.actor_id).await?;
        let ours = fork.forked_from.as_deref() == Some(main.actor_id.as_str());
        if !ours || probe.quarantined || !probe.adopted {
            self.discard(&request.scope, &request.world).await?;
            return Err(anyhow!(
                "the copy could not become this fork and was removed"
            ));
        }
        if !probe.certified || probe.standing != "preview" {
            self.certify(
                CELL_ACTOR,
                &fork.actor_id,
                &request.scope,
                Some(&request.world),
            )
            .await?;
        }
        self.order(&main, Step::Ready, request, Some(&fork)).await
    }

    async fn status(&self, scope: &CellScope) -> Result<Vec<ForkRecord>> {
        let main = self.main_of(scope).await?;
        let listed: ForkList = self
            .ask((CELL_ACTOR, &main.actor_id), FORKS_PATH, None)
            .await?;
        Ok(listed.forks)
    }

    async fn discard(&self, scope: &CellScope, world: &str) -> Result<Option<ForkRecord>> {
        let home = cell_key(scope);
        let parts = [home.as_str(), FORK_SEGMENT, world];
        if self.find(&[home.as_str()]).await?.is_none() {
            self.destroy_orphan(&parts).await?;
            return Ok(None);
        }
        let main = self.main_of(scope).await?;
        let held = self.status(scope).await?;
        let Some(fork) = held.into_iter().find(|fork| fork.world == world) else {
            self.destroy_orphan(&parts).await?;
            return Ok(None);
        };
        let request = resumed(scope, &fork);
        self.order(&main, Step::Discard, &request, None).await?;
        self.destroy(&parts).await?;
        self.order(&main, Step::Discarded, &request, None)
            .await
            .map(Some)
    }
}

fn patience() -> Result<Instant> {
    Instant::now()
        .checked_add(PATIENCE)
        .context("the clock is out of range")
}

fn resumed(scope: &CellScope, fork: &ForkRecord) -> ForkRequest {
    ForkRequest {
        scope: scope.clone(),
        world: fork.world.clone(),
        creator: fork.creator.clone(),
        keep_until_ms: fork.keep_until_ms,
    }
}

fn ids(actors: &[Found]) -> BTreeSet<&str> {
    actors.iter().map(|actor| actor.actor_id.as_str()).collect()
}

fn orphaned(actor: &Found, present: &BTreeSet<&str>) -> bool {
    actor
        .forked_from
        .as_deref()
        .is_some_and(|source| !present.contains(source))
}

fn report_strays(name: &str, actors: &[Found], known: &mut Known, swept: &mut Swept) {
    let present = ids(actors);
    for actor in actors.iter().filter(|actor| actor.forked_from.is_some()) {
        let is_fork = name == CELL_ACTOR && matches!(address(&actor.key), Some(Address::Fork(..)));
        let list = if !is_fork {
            &mut swept.unasked
        } else if orphaned(actor, &present) {
            &mut swept.orphaned
        } else {
            continue;
        };
        if known.reported.insert(actor.actor_id.clone()) {
            list.push(actor.key.clone());
        }
    }
}

fn forks_of(scope: &CellScope, cells: &[Found]) -> BTreeSet<String> {
    cells
        .iter()
        .filter_map(|cell| match address(&cell.key) {
            Some(Address::Fork(home, world)) if &home == scope => Some(world),
            Some(Address::Fork(..) | Address::Main(_)) | None => None,
        })
        .collect()
}

fn address(key: &str) -> Option<Address> {
    let parts = slash::deserialize(key);
    match parts.as_slice() {
        [home] => parse_scope_pair(home).ok().map(Address::Main),
        [home, fork, world] if fork == FORK_SEGMENT && is_world(world) => {
            let scope = parse_scope_pair(home).ok()?;
            Some(Address::Fork(scope, world.clone()))
        }
        _ => None,
    }
}
