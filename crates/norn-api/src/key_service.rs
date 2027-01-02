use std::path::PathBuf;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use norn_cell::{DataKey, KeyName};
use serde::Deserialize;
use zeroize::Zeroizing;

use crate::key_service_core::{Told, gone};

const CALL: Duration = Duration::from_secs(10);
const MOST_BYTES: u64 = 65_536;
const DAY_MS: u64 = 86_400_000;
const KEY_BITS: u32 = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
#[doc = "`pub enum KeyTrouble`"]
pub enum KeyTrouble {
    #[doc = "`Missing`"]
    Missing,
    #[doc = "`Unreachable(String)`"]
    Unreachable(String),
    #[doc = "`Stuck(String)`"]
    Stuck(String),
}

impl std::fmt::Display for KeyTrouble {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Missing => f.write_str("the key is gone"),
            Self::Unreachable(why) | Self::Stuck(why) => f.write_str(why),
        }
    }
}

#[doc = "`pub struct KeyService`"]
pub struct KeyService {
    agent: ureq::Agent,
    keys: String,
    token_file: PathBuf,
    backups_kept_ms: u64,
}

impl std::fmt::Debug for KeyService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyService")
            .field("backups_kept_ms", &self.backups_kept_ms)
            .finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct Answer<'a> {
    #[serde(borrow)]
    data: Answered<'a>,
}

#[derive(Deserialize)]
struct Answered<'a> {
    #[serde(borrow, default)]
    plaintext: &'a str,
    #[serde(borrow, default)]
    ciphertext: &'a str,
}

enum Method<'a> {
    Get,
    Post(&'a str),
    Delete,
}

fn no_help(told: Told) -> KeyTrouble {
    KeyTrouble::Unreachable(
        match told {
            Told::Done => "the key service did something else",
            Told::NotThere => "the key service does not know that address",
            Told::Refused => "the key service refused the call",
            Told::Unknown => "the key service failed",
        }
        .to_owned(),
    )
}

fn is_local(address: &str) -> bool {
    ["http://127.0.0.1", "http://localhost", "http://[::1]"]
        .iter()
        .filter_map(|local| address.strip_prefix(local))
        .any(|rest| rest.is_empty() || rest.starts_with([':', '/']))
}

impl KeyService {
    #[doc = "`pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, String>`\n\n# Errors\n\n`Result<Option<Self>, String>`"]
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, String> {
        let Some(address) = lookup("NORN_OPENBAO_ADDR") else {
            return Ok(None);
        };
        let needed = |name: &str| lookup(name).ok_or_else(|| format!("{name} is not set"));
        let address = address.trim_end_matches('/');
        if !address.starts_with("https://") && !is_local(address) {
            return Err("NORN_OPENBAO_ADDR is an https address".to_owned());
        }
        let mount = lookup("NORN_OPENBAO_TRANSIT").unwrap_or_else(|| "transit".to_owned());
        if mount.is_empty()
            || !mount
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"-_/".contains(&byte))
        {
            return Err("NORN_OPENBAO_TRANSIT is the path of a transit engine".to_owned());
        }
        let kept: u64 = needed("NORN_OPENBAO_BACKUPS_KEPT_DAYS")?
            .parse()
            .map_err(|_error| "NORN_OPENBAO_BACKUPS_KEPT_DAYS is a number of days".to_owned())?;
        let roots = lookup("NORN_OPENBAO_CA")
            .map(|pem| crate::http_server::private_roots(pem.as_bytes()))
            .transpose()
            .map_err(|error| format!("NORN_OPENBAO_CA: {error}"))?;
        let agent = ureq::Agent::config_builder()
            .tls_config(crate::http_server::tls_config_trusting(roots))
            .timeout_global(Some(CALL))
            .max_redirects(0)
            .http_status_as_error(false)
            .proxy(None)
            .build()
            .into();
        Ok(Some(Self {
            agent,
            keys: format!("{address}/v1/{mount}"),
            token_file: PathBuf::from(needed("NORN_OPENBAO_TOKEN_FILE")?),
            backups_kept_ms: kept
                .checked_mul(DAY_MS)
                .ok_or_else(|| "NORN_OPENBAO_BACKUPS_KEPT_DAYS is too large".to_owned())?,
        }))
    }

    #[must_use]
    #[doc = "`pub const fn backups_kept_ms(&self) -> u64`"]
    pub const fn backups_kept_ms(&self) -> u64 {
        self.backups_kept_ms
    }

    fn ask(
        &self,
        method: &Method<'_>,
        path: &str,
    ) -> Result<(Told, Zeroizing<Vec<u8>>), KeyTrouble> {
        use std::io::Read as _;
        let unreachable = |why: String| KeyTrouble::Unreachable(why);
        let token = std::fs::read_to_string(&self.token_file)
            .map(Zeroizing::new)
            .map_err(|error| unreachable(format!("the key service's token: {error}")))?;
        let token = token.trim();
        let address = format!("{}/{path}", self.keys);
        let answer = match method {
            Method::Get => self
                .agent
                .get(&address)
                .header("x-vault-token", token)
                .call(),
            Method::Delete => self
                .agent
                .delete(&address)
                .header("x-vault-token", token)
                .call(),
            Method::Post(body) => self
                .agent
                .post(&address)
                .header("x-vault-token", token)
                .header("content-type", "application/json")
                .send(*body),
        };
        let mut answer =
            answer.map_err(|error| unreachable(format!("the key service: {error}")))?;
        let mut body = Zeroizing::new(Vec::with_capacity(4_096));
        answer
            .body_mut()
            .as_reader()
            .take(MOST_BYTES)
            .read_to_end(&mut body)
            .map_err(|error| unreachable(format!("the key service: {error}")))?;
        let status = answer.status().as_u16();
        Ok((crate::key_service_core::told(status), body))
    }

    fn done(&self, method: &Method<'_>, path: &str) -> Result<(), KeyTrouble> {
        match self.ask(method, path)?.0 {
            Told::Done => Ok(()),
            told => Err(no_help(told)),
        }
    }

    fn held(&self, name: &KeyName) -> Result<Told, KeyTrouble> {
        let (told, _about) = self.ask(&Method::Get, &format!("keys/{}", name.as_str()))?;
        match told {
            Told::Done | Told::NotThere => Ok(told),
            Told::Refused | Told::Unknown => Err(no_help(told)),
        }
    }

    fn unwrapped(
        &self,
        name: &KeyName,
        path: &str,
        body: &str,
    ) -> Result<(DataKey, String), KeyTrouble> {
        let (told, answer) = self.ask(&Method::Post(body), path)?;
        match told {
            Told::Done => {}
            Told::NotThere | Told::Refused if self.held(name)? == Told::NotThere => {
                return Err(KeyTrouble::Missing);
            }
            Told::NotThere | Told::Refused | Told::Unknown => return Err(no_help(told)),
        }
        let unread = || KeyTrouble::Unreachable("the key service's answer is not a key".to_owned());
        let answer: Answer<'_> = serde_json::from_slice(&answer).map_err(|_error| unread())?;
        let key = STANDARD
            .decode(answer.data.plaintext)
            .ok()
            .and_then(DataKey::new)
            .ok_or_else(unread)?;
        Ok((key, answer.data.ciphertext.to_owned()))
    }

    #[doc = "`pub fn create(&self, name: &KeyName) -> Result<(DataKey, String), KeyTrouble>`\n\n# Errors\n\n`Result<(DataKey, String), KeyTrouble>`"]
    pub fn create(&self, name: &KeyName) -> Result<(DataKey, String), KeyTrouble> {
        let settings = serde_json::json!({
            "type": "aes256-gcm96",
            "derived": false,
            "exportable": false,
            "allow_plaintext_backup": false,
        })
        .to_string();
        self.done(&Method::Post(&settings), &format!("keys/{}", name.as_str()))?;
        let asked = serde_json::json!({ "bits": KEY_BITS }).to_string();
        let (key, wrapped) = self.unwrapped(
            name,
            &format!("datakey/plaintext/{}", name.as_str()),
            &asked,
        )?;
        if wrapped.is_empty() {
            return Err(KeyTrouble::Unreachable(
                "the key service returned no wrapped key".to_owned(),
            ));
        }
        Ok((key, wrapped))
    }

    #[doc = "`pub fn open(&self, name: &KeyName, wrapped: &str) -> Result<DataKey, KeyTrouble>`\n\n# Errors\n\n`Result<DataKey, KeyTrouble>`"]
    pub fn open(&self, name: &KeyName, wrapped: &str) -> Result<DataKey, KeyTrouble> {
        let asked = serde_json::json!({ "ciphertext": wrapped }).to_string();
        self.unwrapped(name, &format!("decrypt/{}", name.as_str()), &asked)
            .map(|(key, _wrapped)| key)
    }

    #[doc = "`pub fn is_gone(&self, name: &KeyName, (canary, wrapped): (&KeyName, &str)) -> Result<bool, KeyTrouble>`\n\n# Errors\n\n`Result<bool, KeyTrouble>`"]
    pub fn is_gone(
        &self,
        name: &KeyName,
        (canary, wrapped): (&KeyName, &str),
    ) -> Result<bool, KeyTrouble> {
        let held = self.held(name)?;
        if held == Told::Done {
            return Ok(false);
        }
        match self.open(canary, wrapped) {
            Ok(_opens) => Ok(gone(held, true)),
            Err(KeyTrouble::Missing) => Err(KeyTrouble::Unreachable(
                "the key service does not hold this cell's test key, so a missing key proves nothing"
                    .to_owned(),
            )),
            Err(trouble) => Err(trouble),
        }
    }

    #[doc = "`pub fn destroy(&self, name: &KeyName, canary: (&KeyName, &str)) -> Result<(), KeyTrouble>`\n\n# Errors\n\n`Result<(), KeyTrouble>`"]
    pub fn destroy(&self, name: &KeyName, canary: (&KeyName, &str)) -> Result<(), KeyTrouble> {
        if self.is_gone(name, canary)? {
            return Ok(());
        }
        let path = format!("keys/{}", name.as_str());
        let allowed = serde_json::json!({ "deletion_allowed": true }).to_string();
        self.done(&Method::Post(&allowed), &format!("{path}/config"))?;
        self.done(&Method::Delete, &path).map_err(|trouble| {
            KeyTrouble::Stuck(format!(
                "the deletion was sent and its end is not known: {trouble}"
            ))
        })?;
        if self.is_gone(name, canary)? {
            Ok(())
        } else {
            Err(KeyTrouble::Unreachable(
                "the key service still holds the key after deleting it".to_owned(),
            ))
        }
    }
}
