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
use crate::fork_registry::{
    FORKS_PATH, ForkAnswer, ForkList, ForkOrder, ForkRecord, MAX_CREATOR_BYTES, valid_creator,
};
use crate::home::{
    FORK_SEGMENT, HOME_PATH, HomeCertificate, HomeMove, HomeProbe, is_world, written,
};
use crate::work_fence::{WORK_FENCE_PATH, WorkFence, WorkFenced};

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

#[derive(Debug, Default)]
#[doc = "`pub struct Rehomed`"]
pub struct Rehomed {
    #[doc = "`pub planned: Vec<String>`"]
    pub planned: Vec<String>,
    #[doc = "`pub moved: Vec<String>`"]
    pub moved: Vec<String>,
    #[doc = "`pub standing: Vec<String>`"]
    pub standing: Vec<String>,
    #[doc = "`pub elsewhere: Vec<String>`"]
    pub elsewhere: Vec<String>,
    #[doc = "`pub skipped: Vec<String>`"]
    pub skipped: Vec<String>,
    #[doc = "`pub failed: Vec<String>`"]
    pub failed: Vec<String>,
}

#[derive(Debug, Default)]
#[doc = "`pub struct FencedCells`"]
pub struct FencedCells {
    #[doc = "`pub planned: Vec<String>`"]
    pub planned: Vec<String>,
    #[doc = "`pub fenced: Vec<String>`"]
    pub fenced: Vec<String>,
    #[doc = "`pub failed: Vec<String>`"]
    pub failed: Vec<String>,
}

enum Rehome {
    Standing,
    Elsewhere(String),
    Skip(String),
    Move(HomeCertificate),
}

fn rehome(probe: HomeProbe, from: &str, wanted: &HomeCertificate) -> Rehome {
    if probe.certified {
        return Rehome::Standing;
    }
    let Some(old) = probe.paper else {
        return Rehome::Skip("it holds no certificate that can be read".to_owned());
    };
    let named = HomeCertificate {
        deployment: old.deployment.clone(),
        signature: old.signature.clone(),
        ..wanted.clone()
    };
    if old != named {
        Rehome::Skip("its certificate names another cell".to_owned())
    } else if old.deployment != from {
        Rehome::Elsewhere(format!("its certificate is from {}", old.deployment))
    } else if wanted.world.is_some() && !probe.adopted {
        Rehome::Skip("it never became a fork".to_owned())
    } else {
        Rehome::Move(old)
    }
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

    async fn seat(
        &self,
        actor: (&str, &str),
        wanted: &HomeCertificate,
        offer: String,
    ) -> Result<()> {
        let after: HomeProbe = self.ask(actor, HOME_PATH, Some(offer)).await?;
        let due = if wanted.world.is_some() {
            "preview"
        } else {
            "main"
        };
        ensure!(
            after.certified
                && after.standing == due
                && after.paper.is_none_or(|held| held == *wanted),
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
            let asked = self.keep_certified(name, &actor.actor_id, &scope, None);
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
        let present = ids(&cells);
        for fork in cells.iter().filter(|cell| orphaned(cell, &present)) {
            if let Some(Address::Fork(scope, world)) = address(&fork.key) {
                self.renew_fork(&scope, &world, &fork.actor_id, known, &mut swept)
                    .await;
            }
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
            match self.tidy_forks(&scope, present, known, &mut swept).await {
                Ok(Some(settled)) => {
                    known.settled.insert(main.actor_id.clone(), settled);
                }
                Ok(None) => {}
                Err(error) => swept.failed.push(format!("{}: {error:#}", main.key)),
            }
        }
        Ok(swept)
    }

    async fn keep_certified(
        &self,
        name: &str,
        actor_id: &str,
        scope: &CellScope,
        world: Option<&str>,
    ) -> Result<bool> {
        let probe = self.probe(name, actor_id).await?;
        let wanted = self
            .signer
            .certificate(&self.namespace, actor_id, scope, world);
        let due = match (
            probe.standing.as_str(),
            probe.certified,
            probe.enforced,
            probe.adopted,
            world,
        ) {
            ("main", true, _, false, None) | ("preview", true, _, true, Some(_)) => {
                let held = probe
                    .paper
                    .context("its runner is too old to show its certificate")?;
                held != wanted
            }
            ("refused", false, true, true, Some(_)) if probe.paper.is_none() => true,
            ("refused", false, _, false, Some(_)) if probe.paper.is_none() => false,
            ("uncertified", false, _, false, None) | ("main", false, false, false, None) => true,
            (standing, _, _, _, _) => {
                bail!("the cell stands as {standing} and cannot be certified")
            }
        };
        if due {
            self.seat((name, actor_id), &wanted, written(&wanted)?)
                .await?;
        }
        Ok(due)
    }

    #[doc = "`pub async fn rehome(&self, from: &str, only: Option<&CellScope>, apply: bool) -> Result<Rehomed>`\n\n# Errors\n\n`Result<Rehomed>`"]
    pub async fn rehome(
        &self,
        from: &str,
        only: Option<&CellScope>,
        apply: bool,
    ) -> Result<Rehomed> {
        let (mut mains, mut forks) = (Vec::new(), Vec::new());
        let mut told = Rehomed::default();
        for name in [CELL_ACTOR, AGENT_ACTOR] {
            for actor in self.every(name).await? {
                match (address(&actor.key), actor.forked_from.is_some()) {
                    (Some(Address::Main(scope)), false) => mains.push((name, actor, scope, None)),
                    (Some(Address::Fork(scope, world)), true) if name == CELL_ACTOR => {
                        forks.push((name, actor, scope, Some(world)));
                    }
                    (Some(Address::Main(_) | Address::Fork(..)), _) => told
                        .skipped
                        .push(format!("{}: it is a copy nobody asked for", actor.key)),
                    (None, _) => told
                        .skipped
                        .push(format!("{}: its key names no cell", actor.key)),
                }
            }
        }
        mains.append(&mut forks);
        for (name, actor, scope, world) in mains {
            if only.is_some_and(|only| only != &scope) {
                continue;
            }
            let wanted =
                self.signer
                    .certificate(&self.namespace, &actor.actor_id, &scope, world.as_deref());
            let asked = self.rehome_one((name, &actor.actor_id), from, wanted, apply);
            match tokio::time::timeout(ONE_CELL, asked)
                .await
                .unwrap_or_else(|_late| Err(anyhow!("the cell did not answer in time")))
            {
                Ok(Rehome::Standing) => told.standing.push(actor.key),
                Ok(Rehome::Elsewhere(why)) => {
                    told.elsewhere.push(format!("{}: {why}", actor.key));
                }
                Ok(Rehome::Skip(why)) => told.skipped.push(format!("{}: {why}", actor.key)),
                Ok(Rehome::Move(_)) if apply => told.moved.push(actor.key),
                Ok(Rehome::Move(_)) => told.planned.push(actor.key),
                Err(error) => told.failed.push(format!("{}: {error:#}", actor.key)),
            }
        }
        Ok(told)
    }

    async fn rehome_one(
        &self,
        (name, actor_id): (&str, &str),
        from: &str,
        wanted: HomeCertificate,
        apply: bool,
    ) -> Result<Rehome> {
        let found = rehome(self.probe(name, actor_id).await?, from, &wanted);
        if let Rehome::Move(old) = &found
            && apply
        {
            let mut order = HomeMove {
                replaces: old.clone(),
                certificate: wanted.clone(),
                signature: String::new(),
            };
            order.signature = self.signer.sign(&order.message());
            self.seat((name, actor_id), &wanted, written(&order)?)
                .await?;
        }
        Ok(found)
    }

    #[doc = "`pub async fn fence_work(&self, operator: &str, only: Option<&CellScope>, apply: bool) -> Result<FencedCells>`\n\n# Errors\n\n`Result<FencedCells>`"]
    pub async fn fence_work(
        &self,
        operator: &str,
        only: Option<&CellScope>,
        apply: bool,
    ) -> Result<FencedCells> {
        ensure!(
            valid_creator(operator),
            "an operator is named by 1 to {MAX_CREATOR_BYTES} JSON bytes without control characters"
        );
        let mut told = FencedCells::default();
        for cell in self.every(CELL_ACTOR).await? {
            let (Some(Address::Main(scope)), None) = (address(&cell.key), &cell.forked_from) else {
                continue;
            };
            if only.is_some_and(|only| only != &scope) {
                continue;
            }
            if !apply {
                told.planned.push(cell.key);
                continue;
            }
            match tokio::time::timeout(ONE_CELL, self.fence_cell(operator, &cell.actor_id))
                .await
                .unwrap_or_else(|_late| Err(anyhow!("the cell did not answer in time")))
            {
                Ok(count) => told.fenced.push(format!("{}: {count}", cell.key)),
                Err(error) => told.failed.push(format!("{}: {error:#}", cell.key)),
            }
        }
        Ok(told)
    }

    async fn fence_cell(&self, operator: &str, actor_id: &str) -> Result<u64> {
        let mut order = WorkFence {
            deployment: self.signer.deployment.clone(),
            namespace: self.namespace.clone(),
            actor_id: actor_id.to_owned(),
            operator: operator.to_owned(),
            asked_ms: now_ms(),
            signature: String::new(),
        };
        order.signature = self.signer.sign(&order.message());
        let told: WorkFenced = self
            .ask(
                (CELL_ACTOR, actor_id),
                WORK_FENCE_PATH,
                Some(written(&order)?),
            )
            .await?;
        Ok(told.fenced)
    }

    #[must_use]
    #[doc = "`pub fn place(&self) -> String`"]
    pub fn place(&self) -> String {
        format!(
            "{} in {} as {}",
            self.endpoint, self.namespace, self.signer.deployment
        )
    }

    async fn tidy_forks(
        &self,
        scope: &CellScope,
        present: BTreeSet<String>,
        known: &mut Known,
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
                        if let Some(actor_id) = &fork.fork_actor_id {
                            settled &= self
                                .renew_fork(scope, &fork.world, actor_id, known, swept)
                                .await;
                        }
                    }
                    continue;
                }
                Tidy::Lost => {
                    swept.lost.push(name);
                    continue;
                }
                Tidy::Resume => self.make(&resumed(scope, &fork)).await.map(drop),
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
                at: at_ms,
                every: known.every_ms,
                until: until_ms,
            },
        }))
    }

    async fn renew_fork(
        &self,
        scope: &CellScope,
        world: &str,
        actor_id: &str,
        known: &mut Known,
        swept: &mut Swept,
    ) -> bool {
        if known.certified.contains(actor_id) {
            return true;
        }
        let name = format!("{}#{world}", cell_key(scope));
        let asked = self.keep_certified(CELL_ACTOR, actor_id, scope, Some(world));
        match tokio::time::timeout(ONE_CELL, asked)
            .await
            .unwrap_or_else(|_late| Err(anyhow!("the fork did not answer in time")))
        {
            Ok(issued) => {
                known.certified.insert(actor_id.to_owned());
                if issued {
                    swept.certified.push(name);
                }
                true
            }
            Err(error) => {
                swept.failed.push(format!("{name}: {error:#}"));
                false
            }
        }
    }

    async fn make(&self, request: &ForkRequest) -> Result<ForkRecord> {
        ensure!(is_world(&request.world), "a fork is named by 32 hex digits");
        let main = self.main_of(&request.scope).await?;
        ensure!(
            self.probe(CELL_ACTOR, &main.actor_id).await?.enforced,
            "set NORN_HOME_ENFORCED=true on every runner before making forks"
        );
        let asked = self.order(&main, Step::Request, request, None).await?;
        if asked.stage == Stage::Ready {
            return Ok(asked);
        }
        let home = cell_key(&request.scope);
        let parts = [home.as_str(), FORK_SEGMENT, request.world.as_str()];
        let fork = self.copy(&main, &parts).await?;
        let probe = self.probe(CELL_ACTOR, &fork.actor_id).await?;
        let ours = fork.forked_from.as_deref() == Some(main.actor_id.as_str());
        if !ours || !probe.adopted {
            self.discard(&request.scope, &request.world).await?;
            return Err(anyhow!(
                "the copy could not become this fork and was removed"
            ));
        }
        self.keep_certified(
            CELL_ACTOR,
            &fork.actor_id,
            &request.scope,
            Some(&request.world),
        )
        .await?;
        self.order(&main, Step::Ready, request, Some(&fork)).await
    }
}

#[async_trait::async_trait]
impl ForkHost for RivetForkHost {
    async fn fork(&self, request: &ForkRequest) -> Result<ForkRecord> {
        ensure!(
            valid_creator(&request.creator),
            "a fork creator is 1 to {MAX_CREATOR_BYTES} JSON bytes without control characters"
        );
        self.make(request).await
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

#[cfg(test)]
mod laws {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use anyhow::{Context as _, Result, ensure};
    use axum::extract::{Path, Query, State};
    use axum::routing::{delete, get, post};
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use norn_api::scope::CellScope;
    use rivetkit_shared_types::actor_key::slash;
    use serde_json::{Value, json};
    use tokio::sync::Mutex;

    use super::{
        FORK_SEGMENT, ForkHost as _, ForkOrder, ForkRecord, ForkRequest, HomeCertificate,
        HomeProbe, HomeSigner, Known, MAX_CREATOR_BYTES, RivetForkHost, Stage, Step,
    };
    use crate::fork_core::advance;
    use crate::home::HomeTrust;

    const DEPLOYMENT: &str = "test-engine";
    const NAMESPACE: &str = "default";
    const WORLD: &str = "0123456789abcdef0123456789abcdef";

    #[derive(Clone)]
    struct MockActor {
        actor_id: String,
        key: String,
        forked_from: Option<String>,
        probe: HomeProbe,
    }

    struct MockEngine {
        cells: Mutex<Vec<MockActor>>,
        forks: Mutex<Vec<ForkRecord>>,
        certify_calls: Mutex<Vec<String>>,
        order_steps: Mutex<Vec<Step>>,
        trust: HomeTrust,
        requests: AtomicUsize,
    }

    impl MockEngine {
        fn new(cells: Vec<MockActor>) -> Result<Arc<Self>> {
            Self::with_forks(cells, Vec::new())
        }

        fn with_forks(cells: Vec<MockActor>, forks: Vec<ForkRecord>) -> Result<Arc<Self>> {
            let public = test_signer()?.public_key();
            let trust = HomeTrust::from_lookup(|name| match name {
                "NORN_HOME_DEPLOYMENT" => Some(DEPLOYMENT.to_owned()),
                "NORN_HOME_KEYS" => Some(public.clone()),
                "NORN_HOME_ENFORCED" => Some("true".to_owned()),
                _ => None,
            })?
            .context("mock trust")?;
            Ok(Arc::new(Self {
                cells: Mutex::new(cells),
                forks: Mutex::new(forks),
                certify_calls: Mutex::new(Vec::new()),
                order_steps: Mutex::new(Vec::new()),
                trust,
                requests: AtomicUsize::new(0),
            }))
        }
    }

    async fn list_actors(
        State(state): State<Arc<MockEngine>>,
        Query(params): Query<BTreeMap<String, String>>,
    ) -> axum::Json<Value> {
        state.requests.fetch_add(1, Ordering::Relaxed);
        let name = params.get("name").map_or_default(String::as_str);
        let wanted_key = params.get("key").map(String::as_str);
        let actors: Vec<Value> = if name == "cell" {
            let cells = state.cells.lock().await;
            cells
                .iter()
                .filter(|actor| wanted_key.is_none_or(|key| actor.key == key))
                .map(|actor| {
                    json!({
                        "actor_id": actor.actor_id,
                        "key": actor.key,
                        "forked_from": actor.forked_from,
                    })
                })
                .collect()
        } else {
            Vec::new()
        };
        axum::Json(json!({ "actors": actors }))
    }

    async fn get_home(
        State(state): State<Arc<MockEngine>>,
        Path(actor_and_token): Path<String>,
    ) -> (http::StatusCode, axum::Json<Value>) {
        state.requests.fetch_add(1, Ordering::Relaxed);
        let actor_id = actor_and_token
            .split_once('@')
            .map_or(actor_and_token.as_str(), |(id, _)| id);
        let cells = state.cells.lock().await;
        let probe = cells
            .iter()
            .find(|actor| actor.actor_id == actor_id)
            .map(|actor| actor.probe.clone());
        drop(cells);
        match probe {
            Some(probe) => (http::StatusCode::OK, axum::Json(json!(probe))),
            None => (
                http::StatusCode::NOT_FOUND,
                axum::Json(json!({"code": "not_found"})),
            ),
        }
    }

    async fn post_home(
        State(state): State<Arc<MockEngine>>,
        Path(actor_and_token): Path<String>,
        body: String,
    ) -> (http::StatusCode, axum::Json<Value>) {
        state.requests.fetch_add(1, Ordering::Relaxed);
        let actor_id = actor_and_token
            .split_once('@')
            .map_or(actor_and_token.as_str(), |(id, _)| id);
        state.certify_calls.lock().await.push(actor_id.to_owned());
        let parsed = serde_json::from_str::<HomeCertificate>(&body);
        let mut cells = state.cells.lock().await;
        let updated = cells
            .iter_mut()
            .find(|actor| actor.actor_id == actor_id)
            .filter(|_| parsed.is_ok())
            .map(|actor| {
                let fork = parsed.as_ref().is_ok_and(|paper| paper.world.is_some());
                actor.probe.certified = true;
                actor.probe.standing = if fork { "preview" } else { "main" }.to_owned();
                actor.probe.paper = parsed.ok();
                actor.probe.clone()
            });
        drop(cells);
        match updated {
            Some(probe) => (http::StatusCode::OK, axum::Json(json!(probe))),
            None => (
                http::StatusCode::FORBIDDEN,
                axum::Json(json!({"code": "authz.denied"})),
            ),
        }
    }

    async fn delete_actor(
        State(state): State<Arc<MockEngine>>,
        Path(actor_id): Path<String>,
    ) -> http::StatusCode {
        state.requests.fetch_add(1, Ordering::Relaxed);
        let mut cells = state.cells.lock().await;
        cells.retain(|actor| actor.actor_id != actor_id);
        drop(cells);
        http::StatusCode::OK
    }

    async fn get_forks(State(state): State<Arc<MockEngine>>) -> axum::Json<Value> {
        state.requests.fetch_add(1, Ordering::Relaxed);
        let forks = state.forks.lock().await.clone();
        axum::Json(json!({ "format": "norn/forks@1", "forks": forks }))
    }

    async fn post_forks(
        State(state): State<Arc<MockEngine>>,
        Path(actor_and_token): Path<String>,
        body: String,
    ) -> (http::StatusCode, axum::Json<Value>) {
        state.requests.fetch_add(1, Ordering::Relaxed);
        let actor_id = actor_and_token
            .split_once('@')
            .map_or(actor_and_token.as_str(), |(id, _)| id);
        let Ok(order) = serde_json::from_str::<ForkOrder>(&body) else {
            return (
                http::StatusCode::FORBIDDEN,
                axum::Json(json!({"code": "authz.denied"})),
            );
        };
        if !order.admitted(&state.trust, NAMESPACE, actor_id) {
            return (
                http::StatusCode::FORBIDDEN,
                axum::Json(json!({"code": "authz.denied"})),
            );
        }
        state.order_steps.lock().await.push(order.step);
        let mut forks = state.forks.lock().await;
        let held = forks.iter_mut().find(|fork| fork.world == order.world);
        let Some(phase) = advance(held.as_ref().map(|fork| fork.stage), order.step) else {
            return (
                http::StatusCode::FORBIDDEN,
                axum::Json(json!({"code": "authz.denied"})),
            );
        };
        let record = if let Some(existing) = held {
            existing.stage = phase;
            if let Some(id) = order.fork_actor_id {
                existing.fork_actor_id = Some(id);
            }
            existing.clone()
        } else {
            let fresh = ForkRecord {
                world: order.world,
                stage: phase,
                source_actor_id: order.source_actor_id,
                fork_actor_id: order.fork_actor_id,
                creator: order.creator,
                asked_ms: 1,
                keep_until_ms: order.keep_until_ms,
            };
            forks.push(fresh.clone());
            fresh
        };
        drop(forks);
        (
            http::StatusCode::OK,
            axum::Json(json!({ "format": "norn/fork@1", "fork": record })),
        )
    }

    async fn start_engine(state: Arc<MockEngine>) -> Result<(String, tokio::task::JoinHandle<()>)> {
        let app = axum::Router::new()
            .route(
                "/metadata",
                get(|State(state): State<Arc<MockEngine>>| async move {
                    state.requests.fetch_add(1, Ordering::Relaxed);
                    axum::Json(json!({}))
                }),
            )
            .route("/actors", get(list_actors))
            .route("/actors/{actor_id}", delete(delete_actor))
            .route(
                "/gateway/{actor_and_token}/request/_norn/home",
                get(get_home).post(post_home),
            )
            .route(
                "/gateway/{actor_and_token}/request/_norn/forks",
                get(get_forks).post(post_forks),
            )
            .route(
                "/{*rest}",
                post(|State(state): State<Arc<MockEngine>>| async move {
                    state.requests.fetch_add(1, Ordering::Relaxed);
                    (
                        http::StatusCode::INTERNAL_SERVER_ERROR,
                        axum::Json(json!({})),
                    )
                }),
            )
            .with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let _served = axum::serve(listener, app).await;
        });
        Ok((endpoint, server))
    }

    fn test_signer() -> Result<HomeSigner> {
        HomeSigner::new(DEPLOYMENT.to_owned(), &STANDARD.encode([7_u8; 32]))
    }

    fn paper(seed: u8, actor_id: &str, world: Option<&str>) -> Result<HomeCertificate> {
        let signer = HomeSigner::new(DEPLOYMENT.to_owned(), &STANDARD.encode([seed; 32]))?;
        let scope = CellScope {
            org_id: "org_demo".to_owned(),
            environment_id: "prod".to_owned(),
        };
        Ok(signer.certificate(NAMESPACE, actor_id, &scope, world))
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Outcome {
        SkipAlreadyCertified,
        Certify,
        Refuse,
    }

    async fn run_sweep_case(
        standing: &str,
        certified: bool,
        enforced: bool,
        adopted: bool,
        key: u8,
        expected: Outcome,
    ) -> Result<()> {
        let main_key = slash::serialize(&["org_demo/prod"]);
        let stray_key = slash::serialize(&["org_other/prod"]);
        let main_actor = MockActor {
            actor_id: "cell-1".to_owned(),
            key: main_key.clone(),
            forked_from: None,
            probe: HomeProbe {
                format: "norn/home@1".to_owned(),
                actor_id: "cell-1".to_owned(),
                namespace: NAMESPACE.to_owned(),
                standing: standing.to_owned(),
                certified,
                adopted,
                enforced,
                commits: Some(1),
                paper: certified.then(|| paper(key, "cell-1", None)).transpose()?,
            },
        };
        let stray_actor = MockActor {
            actor_id: "cell-stray".to_owned(),
            key: stray_key.clone(),
            forked_from: Some("cell-1".to_owned()),
            probe: HomeProbe {
                format: "norn/home@1".to_owned(),
                actor_id: "cell-stray".to_owned(),
                namespace: NAMESPACE.to_owned(),
                standing: "refused".to_owned(),
                certified: false,
                adopted: false,
                enforced: true,
                commits: Some(1),
                paper: None,
            },
        };
        let engine = MockEngine::new(vec![main_actor, stray_actor])?;
        let (endpoint, server) = start_engine(Arc::clone(&engine)).await?;
        let host = RivetForkHost::connect(
            &endpoint,
            Some(NAMESPACE.to_owned()),
            Some("default".to_owned()),
            test_signer()?,
        )?;
        let mut known = Known::default();
        let first = host.sweep(&mut known).await?;
        ensure!(first.unasked == vec![stray_key]);
        let called = engine.certify_calls.lock().await.clone();
        match expected {
            Outcome::SkipAlreadyCertified => {
                ensure!(called.is_empty());
                ensure!(first.certified.is_empty());
                ensure!(first.failed.is_empty());
                ensure!(known.certified.contains("cell-1"));
            }
            Outcome::Certify => {
                ensure!(called == vec!["cell-1".to_owned()]);
                ensure!(first.certified == vec![main_key]);
                ensure!(first.failed.is_empty());
                ensure!(known.certified.contains("cell-1"));
            }
            Outcome::Refuse => {
                ensure!(called.is_empty());
                ensure!(first.certified.is_empty());
                ensure!(first.failed.len() == 1);
                let message = first.failed.first().context("failure message")?;
                ensure!(message.contains(standing));
                ensure!(!known.certified.contains("cell-1"));
            }
        }
        let second = host.sweep(&mut known).await?;
        ensure!(second.unasked.is_empty());
        if expected == Outcome::Refuse {
            ensure!(second.failed.len() == 1);
            ensure!(!known.certified.contains("cell-1"));
            ensure!(engine.certify_calls.lock().await.is_empty());
        } else {
            ensure!(second.failed.is_empty());
            ensure!(second.certified.is_empty());
        }
        server.abort();
        Ok(())
    }

    #[test]
    fn sweep_only_certifies_eligible_homes_and_refuses_other_standings() -> Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let cases = [
            ("refused", false, true, false, 7, Outcome::Refuse),
            ("refused", false, false, false, 7, Outcome::Refuse),
            ("refused", true, true, false, 7, Outcome::Refuse),
            ("preview", true, true, true, 7, Outcome::Refuse),
            ("preview", false, true, false, 7, Outcome::Refuse),
            ("quarantined", false, true, false, 7, Outcome::Refuse),
            ("unknown", false, true, false, 7, Outcome::Refuse),
            ("main", false, true, false, 7, Outcome::Refuse),
            ("uncertified", true, true, false, 7, Outcome::Refuse),
            ("uncertified", false, true, true, 7, Outcome::Refuse),
            ("main", true, true, true, 7, Outcome::Refuse),
            ("main", false, false, true, 7, Outcome::Refuse),
            ("main", true, true, false, 7, Outcome::SkipAlreadyCertified),
            ("main", true, false, false, 7, Outcome::SkipAlreadyCertified),
            ("main", true, true, false, 8, Outcome::Certify),
            ("main", true, false, false, 8, Outcome::Certify),
            ("uncertified", false, true, false, 7, Outcome::Certify),
            ("uncertified", false, false, false, 7, Outcome::Certify),
            ("main", false, false, false, 7, Outcome::Certify),
        ];
        crate::check_oracle(
            cases,
            |(standing, certified, enforced, adopted, key, expected)| {
                runtime.block_on(run_sweep_case(
                    standing, certified, enforced, adopted, key, expected,
                ))
            },
        )
    }

    #[test]
    fn fork_rejects_empty_and_oversized_creators_before_contacting_engine() -> Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let half = MAX_CREATOR_BYTES.div_euclid(2);
        let invalid = [
            String::new(),
            "a".repeat(MAX_CREATOR_BYTES.saturating_add(1)),
            "\u{00e9}".repeat(half.saturating_add(1)),
            "\"".repeat(half.saturating_add(1)),
            "\\".repeat(half.saturating_add(1)),
            "\0".to_owned(),
            "\x01".repeat(MAX_CREATOR_BYTES),
            "op\n1".to_owned(),
            "op\x7f1".to_owned(),
            "x".repeat(16_384),
        ];
        crate::check_oracle(invalid, |creator| {
            runtime.block_on(async {
                let engine = MockEngine::new(Vec::new())?;
                let (endpoint, server) = start_engine(Arc::clone(&engine)).await?;
                let host = RivetForkHost::connect(
                    &endpoint,
                    Some(NAMESPACE.to_owned()),
                    Some("default".to_owned()),
                    test_signer()?,
                )?;
                let request = ForkRequest {
                    scope: CellScope {
                        org_id: "org_demo".to_owned(),
                        environment_id: "prod".to_owned(),
                    },
                    world: WORLD.to_owned(),
                    creator,
                    keep_until_ms: None,
                };
                ensure!(host.fork(&request).await.is_err());
                ensure!(engine.requests.load(Ordering::Relaxed) == 0);
                server.abort();
                Ok(())
            })
        })
    }

    async fn run_legacy_cleanup_case(creator: String) -> Result<()> {
        let scope = CellScope {
            org_id: "org_demo".to_owned(),
            environment_id: "prod".to_owned(),
        };
        let main_key = slash::serialize(&["org_demo/prod"]);
        let fork_key = slash::serialize(&["org_demo/prod", FORK_SEGMENT, WORLD]);
        let main_actor = MockActor {
            actor_id: "cell-1".to_owned(),
            key: main_key,
            forked_from: None,
            probe: HomeProbe {
                format: "norn/home@1".to_owned(),
                actor_id: "cell-1".to_owned(),
                namespace: NAMESPACE.to_owned(),
                standing: "main".to_owned(),
                certified: true,
                adopted: false,
                enforced: true,
                commits: Some(1),
                paper: Some(paper(7, "cell-1", None)?),
            },
        };
        let fork_actor = MockActor {
            actor_id: "cell-fork-1".to_owned(),
            key: fork_key,
            forked_from: Some("cell-1".to_owned()),
            probe: HomeProbe {
                format: "norn/home@1".to_owned(),
                actor_id: "cell-fork-1".to_owned(),
                namespace: NAMESPACE.to_owned(),
                standing: "preview".to_owned(),
                certified: true,
                adopted: true,
                enforced: true,
                commits: Some(1),
                paper: Some(paper(8, "cell-fork-1", Some(WORLD))?),
            },
        };
        let stored_fork = ForkRecord {
            world: WORLD.to_owned(),
            stage: Stage::Requested,
            source_actor_id: "cell-1".to_owned(),
            fork_actor_id: None,
            creator: creator.clone(),
            asked_ms: 1,
            keep_until_ms: None,
        };
        let engine = MockEngine::with_forks(vec![main_actor, fork_actor], vec![stored_fork])?;
        let (endpoint, server) = start_engine(Arc::clone(&engine)).await?;
        let host = RivetForkHost::connect(
            &endpoint,
            Some(NAMESPACE.to_owned()),
            Some("default".to_owned()),
            test_signer()?,
        )?;
        let mut known = Known::default();
        let swept = host.sweep(&mut known).await?;
        ensure!(swept.failed.is_empty());
        ensure!(*engine.certify_calls.lock().await == vec!["cell-fork-1".to_owned()]);
        ensure!(swept.finished == vec![format!("org_demo/prod#{WORLD}")]);
        let discarded = host.discard(&scope, WORLD).await?.context("discarded")?;
        ensure!(discarded.stage == Stage::Discarded);
        ensure!(discarded.creator == creator);
        let steps = engine.order_steps.lock().await.clone();
        ensure!(steps == vec![Step::Request, Step::Ready, Step::Discard, Step::Discarded]);
        ensure!(engine.cells.lock().await.len() == 1);
        server.abort();
        Ok(())
    }

    #[test]
    fn discard_and_resume_handle_legacy_creators_for_cleanup() -> Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let legacy = [
            "x".repeat(512),
            "\"".repeat(MAX_CREATOR_BYTES),
            "\x01".repeat(64),
            "legacy\ncreator\x7f".to_owned(),
        ];
        crate::check_oracle(legacy, |creator| {
            runtime.block_on(run_legacy_cleanup_case(creator))
        })
    }
}
