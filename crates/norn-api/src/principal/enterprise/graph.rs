use std::collections::BTreeMap;
use std::io::Read as _;
use std::time::Duration;

use serde_json::{Value, json};
use zeroize::Zeroizing;

use super::{LOGIN, MAX_AGE_MS, SELECTED_FILES, USER_READ, denied, strict_json};
use crate::http_server::post_quantum_tls_config;
use crate::refusal::Refusal;

const SCOPES: &[&str] = &[USER_READ, SELECTED_FILES];
const GRAPH: &str = "https://graph.microsoft.com";
const MAX_BYTES: u64 = 524_288;

fn exact_scopes(response: &str, requested: &[&str]) -> bool {
    let mut granted = std::collections::BTreeSet::new();
    for scope in response.split(' ') {
        let name = scope
            .strip_prefix(GRAPH)
            .and_then(|s| s.strip_prefix('/'))
            .unwrap_or(scope);
        let canonical = match name {
            "user.read" => USER_READ,
            "files.selectedoperations.selected" => SELECTED_FILES,
            _ => name,
        };
        if !requested.contains(&canonical) || !granted.insert(canonical) {
            return false;
        }
    }
    granted.len() == requested.len()
}

enum Origin {
    Microsoft,
    #[cfg(test)]
    Loopback(std::net::SocketAddr),
}

pub(crate) struct Client {
    agent: ureq::Agent,
    secret: Zeroizing<String>,
    origin: Origin,
}

pub(crate) struct Delegation<'a> {
    client: &'a Client,
    authorization: Zeroizing<String>,
}

fn read(response: Result<http::Response<ureq::Body>, ureq::Error>) -> Result<Value, Refusal> {
    let mut res = response.map_err(|_err| denied())?;
    let mut ages = res.headers().get_all("age").iter();
    if res.status() != http::StatusCode::OK
        || res.headers().contains_key("content-range")
        || res.headers().contains_key("warning")
        || ages.next().is_some_and(|value| value != "0")
        || ages.next().is_some()
    {
        return Err(denied());
    }
    let mut bytes = Zeroizing::new(Vec::new());
    res.body_mut()
        .as_reader()
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_err| denied())?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > MAX_BYTES {
        return Err(denied());
    }
    let value = strict_json(&bytes).ok_or_else(denied)?;
    if !value.is_object()
        || ["error", "@odata.nextLink", "@odata.deltaLink", "@removed"]
            .iter()
            .any(|key| value.get(*key).is_some())
    {
        return Err(denied());
    }
    Ok(value)
}

impl Client {
    pub(crate) fn new(secret: Zeroizing<String>) -> Self {
        let agent = ureq::Agent::config_builder()
            .tls_config(post_quantum_tls_config())
            .proxy(None)
            .timeout_global(Some(Duration::from_secs(5)))
            .max_redirects(0)
            .build()
            .into();
        Self {
            agent,
            secret,
            origin: Origin::Microsoft,
        }
    }

    #[cfg(test)]
    pub(crate) fn fixture(secret: Zeroizing<String>, origin: std::net::SocketAddr) -> Self {
        assert!(origin.ip().is_loopback());
        Self {
            origin: Origin::Loopback(origin),
            ..Self::new(secret)
        }
    }

    fn endpoint(&self, uri: &str) -> String {
        match self.origin {
            Origin::Microsoft => uri.to_owned(),
            #[cfg(test)]
            Origin::Loopback(origin) => {
                let path = uri
                    .strip_prefix(LOGIN)
                    .or_else(|| uri.strip_prefix(GRAPH))
                    .unwrap_or("/invalid");
                format!("http://{origin}{path}")
            }
        }
    }

    pub(super) fn public(&self, uri: &str) -> Result<Value, Refusal> {
        read(
            self.agent
                .get(self.endpoint(uri))
                .header("cache-control", "no-cache")
                .call(),
        )
    }

    pub(super) fn on_behalf_of(
        &self,
        tenant: &str,
        audience: &str,
        assertion: &str,
    ) -> Result<Delegation<'_>, Refusal> {
        let endpoint = self.endpoint(&format!("{LOGIN}/{tenant}/oauth2/v2.0/token"));
        let requested = SCOPES
            .iter()
            .map(|name| format!("{GRAPH}/{name}"))
            .collect::<Vec<_>>()
            .join(" ");
        let mut body = read(self.agent.post(endpoint).send_form([
            ("client_id", audience),
            ("client_secret", self.secret.as_str()),
            ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
            ("assertion", assertion),
            ("requested_token_use", "on_behalf_of"),
            ("scope", requested.as_str()),
        ]))?;
        let granted = body
            .get("scope")
            .and_then(Value::as_str)
            .ok_or_else(denied)?;
        if body.get("token_type").and_then(Value::as_str) != Some("Bearer")
            || body
                .get("expires_in")
                .and_then(Value::as_u64)
                .is_none_or(|s| s <= MAX_AGE_MS / 1000)
            || !exact_scopes(granted, SCOPES)
        {
            return Err(denied());
        }
        let Some(Value::String(access)) = body.get_mut("access_token").map(Value::take) else {
            return Err(denied());
        };
        let token = Zeroizing::new(access);
        if token.is_empty() || token.len() > 32_768 || !token.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(denied());
        }
        Ok(Delegation {
            client: self,
            authorization: Zeroizing::new(format!("Bearer {}", token.as_str())),
        })
    }
}

impl Delegation<'_> {
    fn endpoint(&self, path: &str) -> String {
        self.client.endpoint(&format!("{GRAPH}/v1.0{path}"))
    }

    pub(crate) fn get(&self, path: &str) -> Result<Value, Refusal> {
        read(
            self.client
                .agent
                .get(self.endpoint(path))
                .header("authorization", self.authorization.as_str())
                .header("cache-control", "no-cache")
                .call(),
        )
    }

    pub(super) fn membership(
        &self,
        user: &str,
        groups: &BTreeMap<String, String>,
    ) -> Result<Value, Refusal> {
        let me = self.get("/me?$select=id,accountEnabled,userType")?;
        if me.get("accountEnabled").and_then(Value::as_bool) != Some(true)
            || !crate::enterprise_guard::membership_request(
                user,
                me.get("id").and_then(Value::as_str).ok_or_else(denied)?,
                me.get("userType")
                    .and_then(Value::as_str)
                    .ok_or_else(denied)?,
                groups.len(),
            )
        {
            return Err(denied());
        }
        let body = json!({"groupIds":groups.keys().collect::<Vec<_>>()});
        read(
            self.client
                .agent
                .post(self.endpoint("/me/checkMemberGroups"))
                .header("authorization", self.authorization.as_str())
                .header("content-type", "application/json")
                .send(body.to_string().as_str()),
        )
    }

    pub(crate) fn update(
        &self,
        drive: &str,
        item: &str,
        claim: crate::runtime::drive::ClaimedRename<'_>,
    ) -> Result<Value, Refusal> {
        let crate::enterprise_effect::Patch { revision, name } =
            crate::enterprise_effect::file_patch(claim.for_delegation(self)?, drive, item)
                .ok_or_else(denied)?;
        if revision.is_empty() || name.is_empty() {
            return Err(denied());
        }
        let body = json!({"name":name});
        read(
            self.client
                .agent
                .patch(self.endpoint(&format!("/drives/{drive}/items/{item}")))
                .header("authorization", self.authorization.as_str())
                .header("if-match", revision)
                .header("content-type", "application/json")
                .send(body.to_string().as_str()),
        )
    }
}
