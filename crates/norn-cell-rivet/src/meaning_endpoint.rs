use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use norn_api::scope::CellScope;
use norn_cell::lake_store::manifest::sha256_hex;
use norn_cell::search::MEANING_ONE;
use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};

const MOST_ANSWER_BYTES: usize = 1_048_576;
const MOST_DIMS: u32 = 4_096;
const RECIPE: &str = "1";
pub(crate) const MOST_TEXT: usize = 8_000;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Settings {
    url: String,
    model: String,
    dims: u32,
    floor_percent: u8,
    workspaces: BTreeMap<String, BTreeSet<String>>,
    #[serde(default = "usual_megabytes")]
    most_megabytes: u32,
    #[serde(default)]
    shorten: bool,
    #[serde(default)]
    document_prefix: String,
    #[serde(default)]
    query_prefix: String,
    #[serde(default)]
    key_file: Option<PathBuf>,
}

const fn usual_megabytes() -> u32 {
    256
}

#[derive(Debug)]
pub(crate) enum NoVector {
    Refused,
    Unavailable(String),
}

impl std::fmt::Display for NoVector {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused => f.write_str("it refuses every text"),
            Self::Unavailable(why) => f.write_str(why),
        }
    }
}

#[doc = "`pub struct MeaningEndpoint`"]
pub struct MeaningEndpoint {
    client: reqwest::Client,
    url: Url,
    key: Option<String>,
    settings: Settings,
    pin: String,
}

impl std::fmt::Debug for MeaningEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MeaningEndpoint")
            .field("pin", &self.pin)
            .finish_non_exhaustive()
    }
}

#[derive(Serialize)]
struct Asked<'a> {
    model: &'a str,
    input: [&'a str; 1],
    encoding_format: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    dimensions: Option<u32>,
}

#[derive(Deserialize)]
struct Answered {
    data: [Item; 1],
}

#[derive(Deserialize)]
struct Item {
    #[serde(default)]
    index: u64,
    embedding: Vec<f32>,
}

fn same_machine(url: &Url) -> bool {
    let host = url.host_str().unwrap_or_default();
    let literal = host.trim_start_matches('[').trim_end_matches(']');
    url.scheme() == "http"
        && (host == "localhost" || literal.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback()))
}

fn encrypted(url: &Url) -> bool {
    url.scheme() == "https" && url.host_str().is_some_and(|host| !host.is_empty())
}

fn named(parts: &[&str]) -> String {
    let mut out = Vec::new();
    for part in parts {
        out.extend_from_slice(&u64::try_from(part.len()).unwrap_or(u64::MAX).to_le_bytes());
        out.extend_from_slice(part.as_bytes());
    }
    sha256_hex(&out)
}

pub(crate) fn rounded(raw: &[f32], dims: u32) -> Option<Vec<i16>> {
    if u32::try_from(raw.len()).ok()? != dims {
        return None;
    }
    let length = raw
        .iter()
        .map(|part| f64::from(*part) * f64::from(*part))
        .sum::<f64>()
        .sqrt();
    if !length.is_finite() || length <= 0.0 {
        return None;
    }
    let one = f64::from(MEANING_ONE);
    raw.iter()
        .map(|part| {
            let scaled = (f64::from(*part) / length * one).round();
            (scaled.abs() <= one)
                .then(|| format!("{scaled:.0}").parse().ok())
                .flatten()
        })
        .collect()
}

fn read_answer(bytes: &[u8], dims: u32) -> Option<Vec<i16>> {
    let Answered { data: [item] } = serde_json::from_slice(bytes).ok()?;
    (item.index == 0).then(|| rounded(&item.embedding, dims))?
}

impl MeaningEndpoint {
    #[doc = "`pub fn read(path: &Path) -> Result<Self, String>`\n\n# Errors\n\n`Result<Self, String>`"]
    pub fn read(path: &Path) -> Result<Self, String> {
        let raw = std::fs::read(path)
            .map_err(|error| format!("can't read {}: {error}", path.display()))?;
        let settings: Settings = serde_json::from_slice(&raw)
            .map_err(|error| format!("can't use {}: {error}", path.display()))?;
        let url = Url::parse(&settings.url).map_err(|error| format!("url: {error}"))?;
        let plain =
            url.username().is_empty() && url.password().is_none() && url.fragment().is_none();
        let names_one = settings.workspaces.values().any(|them| !them.is_empty());
        if !plain {
            return Err("url must not hold a user name, a password or a fragment".to_owned());
        }
        if !crate::meaning_core::may_leave(names_one, encrypted(&url), same_machine(&url)) {
            return Err(
                "name at least one workspace, and use https, or http to this machine".to_owned(),
            );
        }
        let key = settings
            .key_file
            .as_ref()
            .map(|file| {
                std::fs::read_to_string(file)
                    .map(|key| key.trim().to_owned())
                    .map_err(|error| format!("can't read {}: {error}", file.display()))
            })
            .transpose()?;
        Self::new(settings, url, key)
    }

    fn new(settings: Settings, url: Url, key: Option<String>) -> Result<Self, String> {
        if settings.model.trim().is_empty() {
            return Err("model must name the embedding model".to_owned());
        }
        if settings.dims == 0 || settings.dims > MOST_DIMS {
            return Err(format!("dims must be between 1 and {MOST_DIMS}"));
        }
        if settings.floor_percent == 0 || settings.floor_percent > 100 {
            return Err("floor_percent must be between 1 and 100".to_owned());
        }
        if key
            .as_ref()
            .is_some_and(|key| key.is_empty() || !key.bytes().all(|byte| byte.is_ascii_graphic()))
        {
            return Err("key_file must hold one key on one line".to_owned());
        }
        let pin = named(&[
            RECIPE,
            &settings.model,
            &settings.dims.to_string(),
            if settings.shorten { "shorten" } else { "whole" },
            &settings.document_prefix,
        ]);
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .map_err(|error| error.to_string())?;
        Ok(Self {
            client,
            url,
            key,
            settings,
            pin,
        })
    }

    pub(crate) fn serves(&self, scope: &CellScope) -> bool {
        self.settings
            .workspaces
            .get(&scope.org_id)
            .is_some_and(|environments| environments.contains(&scope.environment_id))
    }

    pub(crate) fn pin(&self) -> &str {
        &self.pin
    }

    pub(crate) const fn dims(&self) -> u32 {
        self.settings.dims
    }

    pub(crate) fn most_bytes(&self) -> usize {
        usize::try_from(self.settings.most_megabytes)
            .unwrap_or(usize::MAX)
            .saturating_mul(1_048_576)
    }

    pub(crate) fn floor(&self) -> i64 {
        let one = i64::from(MEANING_ONE);
        let percent = i64::from(self.settings.floor_percent);
        one.saturating_mul(one)
            .saturating_mul(percent)
            .div_euclid(100)
    }

    pub(crate) async fn record(
        &self,
        scope: &CellScope,
        text: &str,
        within: Duration,
    ) -> Result<Vec<i16>, NoVector> {
        self.ask(scope, &self.settings.document_prefix, text, within)
            .await
    }

    pub(crate) async fn question(
        &self,
        scope: &CellScope,
        text: &str,
        within: Duration,
    ) -> Result<Vec<i16>, NoVector> {
        self.ask(scope, &self.settings.query_prefix, text, within)
            .await
    }

    async fn ask(
        &self,
        scope: &CellScope,
        prefix: &str,
        text: &str,
        within: Duration,
    ) -> Result<Vec<i16>, NoVector> {
        tokio::time::timeout(within, self.exchange(scope, &format!("{prefix}{text}")))
            .await
            .unwrap_or_else(|_late| Err(NoVector::Unavailable("no answer in time".to_owned())))
    }

    async fn exchange(&self, scope: &CellScope, text: &str) -> Result<Vec<i16>, NoVector> {
        let (encrypted, same_machine) = (encrypted(&self.url), same_machine(&self.url));
        if !crate::meaning_core::may_leave(self.serves(scope), encrypted, same_machine) {
            return Err(NoVector::Unavailable(
                "text of this workspace may not be sent there".to_owned(),
            ));
        }
        let unavailable =
            |error: reqwest::Error| NoVector::Unavailable(error.without_url().to_string());
        let mut request = self.client.post(self.url.clone()).json(&Asked {
            model: &self.settings.model,
            input: [text],
            encoding_format: "float",
            dimensions: self.settings.shorten.then_some(self.settings.dims),
        });
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        let mut answer = request.send().await.map_err(unavailable)?;
        match answer.status() {
            StatusCode::OK => {}
            StatusCode::BAD_REQUEST
            | StatusCode::PAYLOAD_TOO_LARGE
            | StatusCode::UNPROCESSABLE_ENTITY => return Err(NoVector::Refused),
            status => return Err(NoVector::Unavailable(format!("status {status}"))),
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = answer.chunk().await.map_err(unavailable)? {
            if bytes.len().saturating_add(chunk.len()) > MOST_ANSWER_BYTES {
                return Err(NoVector::Unavailable("the answer is too long".to_owned()));
            }
            bytes.extend_from_slice(&chunk);
        }
        read_answer(&bytes, self.settings.dims).ok_or_else(|| {
            NoVector::Unavailable(format!(
                "the answer isn't one vector of {} numbers",
                self.settings.dims
            ))
        })
    }
}

static MEANING: OnceLock<Arc<MeaningEndpoint>> = OnceLock::new();

#[doc = "`pub fn install_meaning(endpoint: MeaningEndpoint) -> bool`"]
pub fn install_meaning(endpoint: MeaningEndpoint) -> bool {
    MEANING.set(Arc::new(endpoint)).is_ok()
}

pub(crate) fn meaning_for(scope: &CellScope) -> Option<Arc<MeaningEndpoint>> {
    MEANING.get().filter(|it| it.serves(scope)).cloned()
}
