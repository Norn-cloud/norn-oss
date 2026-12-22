use std::collections::{BTreeMap, BTreeSet};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use jwt_compact::{AlgorithmExt as _, UntrustedToken};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Jwk, RESERVED_HOST_ROLES, Rs256Alg, TIMER_ROLE, VerifyingKeyKind, denied, parse_jwk};
use crate::http_server::parse_oidc_discovery;
use crate::policy::LocalActor;
use crate::refusal::Refusal;
use crate::scope::CellScope;

mod graph;
pub(crate) use graph::{Client, Delegation};

pub(crate) const MAX_AGE_MS: u64 = 10_000;
pub(crate) const USER_READ: &str = "User.Read";
pub(crate) const SELECTED_FILES: &str = "Files.SelectedOperations.Selected";
const MAX_TOKEN_SECONDS: u64 = 5400;
const MAX_GROUPS: usize = 20;
const LOGIN: &str = "https://login.microsoftonline.com";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Directory {
    pub(crate) scope: CellScope,
    pub(crate) tenant: String,
    audience: String,
    client: String,
    groups: BTreeMap<String, String>,
}

pub(crate) struct Session<'a> {
    directory: &'a Directory,
    actor: LocalActor,
    user: String,
    graph: Delegation<'a>,
    started_ms: u64,
    expires_ms: u64,
}

impl Session<'_> {
    pub(crate) fn actor(&self) -> &LocalActor {
        &self.actor
    }

    pub(crate) fn user(&self) -> &str {
        &self.user
    }

    pub(crate) fn graph(&self) -> &Delegation<'_> {
        &self.graph
    }

    pub(crate) const fn started_ms(&self) -> u64 {
        self.started_ms
    }

    pub(crate) fn require_binding(&self, directory: &Directory, now: u64) -> Result<(), Refusal> {
        if !std::ptr::eq(self.directory, directory) {
            return Err(denied());
        }
        self.require_current(now)
    }

    pub(crate) fn require_current(&self, now: u64) -> Result<(), Refusal> {
        if !crate::enterprise_guard::current(self.started_ms, now, self.expires_ms, MAX_AGE_MS) {
            return Err(denied());
        }
        Ok(())
    }
}

pub(crate) fn principal_id(tenant: &str, user: &str) -> String {
    format!("user:entra:{tenant}:{user}")
}

pub(crate) fn guid(id: &str) -> bool {
    id.len() == 36
        && id != "00000000-0000-0000-0000-000000000000"
        && id.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit() && !b.is_ascii_uppercase(),
        })
}

pub(crate) fn strict_json(bytes: &[u8]) -> Option<Value> {
    norn_ir::canonical::parse_json_verbatim(bytes).ok()?;
    serde_json::from_slice(bytes).ok()
}

pub(crate) fn collection(value: &Value) -> Result<&[Value], Refusal> {
    let count = value.get("@odata.count");
    let rows = value
        .get("value")
        .and_then(Value::as_array)
        .ok_or_else(denied)?;
    if !value.as_object().is_some_and(|object| {
        object
            .keys()
            .all(|key| matches!(key.as_str(), "value" | "@odata.context" | "@odata.count"))
    }) || count.is_some_and(|n| {
        n.as_u64()
            .is_none_or(|v| usize::try_from(v).ok() != Some(rows.len()))
    }) {
        return Err(denied());
    }
    Ok(rows)
}

fn scope_part(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-')
}

impl Directory {
    pub(crate) fn validate(&self, scope: &CellScope, declared: &[&str]) -> Result<(), Refusal> {
        let roles = self
            .groups
            .values()
            .map(String::as_str)
            .collect::<BTreeSet<_>>();
        if &self.scope != scope
            || !scope_part(&scope.org_id)
            || !scope_part(&scope.environment_id)
            || ![&self.tenant, &self.audience, &self.client]
                .into_iter()
                .all(|s| guid(s))
            || self.client == self.audience
            || self.groups.is_empty()
            || self.groups.len() > MAX_GROUPS
            || roles.len() != self.groups.len()
            || roles.len() != declared.len()
            || !self.groups.keys().all(|s| guid(s))
            || roles.iter().any(|role| {
                !declared.contains(role)
                    || RESERVED_HOST_ROLES.contains(role)
                    || *role == TIMER_ROLE
                    || role.starts_with("norn.")
            })
        {
            return Err(Refusal::invalid(
                "invalid enterprise scope, application or group mapping",
            ));
        }
        Ok(())
    }

    fn issuer(&self) -> String {
        format!("{LOGIN}/{}/v2.0", self.tenant)
    }

    fn signing_key(&self, client: &Client, kid: &str) -> Option<VerifyingKeyKind> {
        let issuer = self.issuer();
        let discovery = client
            .public(&format!("{issuer}/.well-known/openid-configuration"))
            .ok()?;
        let uri = parse_oidc_discovery(&issuer, &discovery.to_string()).ok()?;
        if uri != format!("{LOGIN}/{}/discovery/v2.0/keys", self.tenant) {
            return None;
        }
        let jwks = client.public(&uri).ok()?;
        let mut keys = jwks
            .get("keys")?
            .as_array()?
            .iter()
            .filter(|jwk| jwk.get("kid").and_then(Value::as_str) == Some(kid));
        let key = keys.next()?;
        if keys.next().is_some()
            || key
                .get("issuer")
                .is_some_and(|iss| iss.as_str() != Some(&issuer))
            || key
                .get("key_ops")
                .is_some_and(|ops| ops != &json!(["verify"]))
        {
            return None;
        }
        let jwk: Jwk = serde_json::from_value(key.clone()).ok()?;
        parse_jwk(jwk).map(|(_, key)| key)
    }

    fn bound_user<'a>(&self, c: &'a Value) -> Option<&'a str> {
        let oid = c.get("oid")?.as_str()?;
        let issuer = self.issuer();
        let account = c.get("acct")?;
        let scope = format!("Norn.{}.{}", self.scope.org_id, self.scope.environment_id);
        if !guid(oid)
            || c.get("iss")?.as_str()? != issuer
            || c.get("tid")?.as_str()? != self.tenant
            || c.get("aud")?.as_str()? != self.audience
            || c.get("azp")?.as_str()? != self.client
            || c.get("ver")?.as_str()? != "2.0"
            || c.get("scp")?.as_str()? != scope
            || c.get("sub")?.as_str()?.trim().is_empty()
            || c.get("idp").is_some_and(|v| v.as_str() != Some(&issuer))
            || c.get("idtyp").is_some_and(|v| v.as_str() != Some("user"))
            || (account.as_str() != Some("0") && account.as_u64() != Some(0))
        {
            return None;
        }
        Some(oid)
    }

    fn verify(&self, client: &Client, assertion: &str, now: u64) -> Option<(String, u64)> {
        if assertion.len() > 32_768 {
            return None;
        }
        let mut parts = assertion.split('.');
        let header = strict_json(&URL_SAFE_NO_PAD.decode(parts.next()?).ok()?)?;
        let payload = strict_json(&URL_SAFE_NO_PAD.decode(parts.next()?).ok()?)?;
        let token = UntrustedToken::new(assertion).ok()?;
        let exp = payload.get("exp")?.as_u64()?;
        let iat = payload.get("iat")?.as_u64()?;
        let nbf = payload.get("nbf")?.as_u64()?;
        if token.algorithm() != "RS256"
            || header.get("typ")?.as_str()? != "JWT"
            || header.get("crit").is_some()
            || header.get("b64").is_some()
            || payload.get("norn").is_some()
            || exp <= now
            || nbf > now
            || iat > now
            || exp.checked_sub(iat)? > MAX_TOKEN_SECONDS
        {
            return None;
        }
        let candidate = self.bound_user(&payload)?;
        let kid = token
            .header()
            .key_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())?;
        let VerifyingKeyKind::Rs256(key) = self.signing_key(client, kid)? else {
            return None;
        };
        let verified = Rs256Alg.validator::<Value>(&key).validate(&token).ok()?;
        let claims = verified.claims();
        let oid = self.bound_user(&claims.custom)?;
        if oid != candidate
            || u64::try_from(claims.expiration?.timestamp()).ok()? != exp
            || u64::try_from(claims.issued_at?.timestamp()).ok()? != iat
            || u64::try_from(claims.not_before?.timestamp()).ok()? != nbf
        {
            return None;
        }
        Some((oid.to_owned(), exp.checked_mul(1000)?))
    }

    pub(crate) fn authenticate<'a>(
        &'a self,
        client: &'a Client,
        assertion: &str,
        started_ms: u64,
    ) -> Result<Session<'a>, Refusal> {
        let (user, expires_ms) = self
            .verify(client, assertion, started_ms / 1000)
            .ok_or_else(denied)?;
        let graph = client.on_behalf_of(&self.tenant, &self.audience, assertion)?;
        let current = graph.membership(&user, &self.groups)?;
        let mut roles = BTreeSet::new();
        for group in collection(&current)? {
            let role = group
                .as_str()
                .and_then(|id| self.groups.get(id))
                .ok_or_else(denied)?;
            if !roles.insert(role.clone()) {
                return Err(denied());
            }
        }
        if roles.is_empty() {
            return Err(denied());
        }
        let actor = LocalActor::new(
            principal_id(&self.tenant, &user),
            roles.into_iter().collect(),
        )
        .with_auth_method("oauth")
        .attested();
        if !actor.is_valid() {
            return Err(denied());
        }
        Ok(Session {
            directory: self,
            actor,
            user,
            graph,
            started_ms,
            expires_ms,
        })
    }
}
