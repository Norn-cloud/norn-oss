use std::collections::BTreeMap;
use std::io;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::State;
use axum::response::{IntoResponse as _, Response};
use axum::{Json, Router, routing::any};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use http::{HeaderMap, Method, StatusCode, Uri};
use rsa::pkcs1v15::SigningKey;
use rsa::rand_core::{TryCryptoRng, TryRng};
use rsa::signature::{SignatureEncoding as _, Signer as _};
use rsa::traits::PublicKeyParts as _;
use serde_json::{Value, json};
use tokio::runtime::Runtime;

use super::{AUDIENCE, CLEARED, CLIENT, MAKER, NOW, OTHER, REQUESTERS, REVIEWERS, TENANT};

pub(super) const SECRET: &str = "synthetic-client-secret";
const PATH: &str = "/v1.0/drives/b!demo/items/item-a";
const LOGIN: &str = "https://login.microsoftonline.com";

struct Entropy;

fn entropy_error(error: getrandom::Error) -> io::Error {
    io::Error::other(error.to_string())
}

impl TryRng for Entropy {
    type Error = io::Error;
    fn try_next_u32(&mut self) -> io::Result<u32> {
        getrandom::u32().map_err(entropy_error)
    }
    fn try_next_u64(&mut self) -> io::Result<u64> {
        getrandom::u64().map_err(entropy_error)
    }
    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> io::Result<()> {
        getrandom::fill(dst).map_err(entropy_error)
    }
}

impl TryCryptoRng for Entropy {}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Fault {
    #[default]
    None,
    InvalidIssuer,
    AmbiguousKey,
    ForeignKeyIssuer,
    UnknownAccountStatus,
    DuplicateAge,
    Stale,
    Warning,
    PartialRange,
    Scopes(&'static str),
    NoSelectedAccess,
    Password,
    WrongReplyTenant,
    WrongReplyName,
    WrongReadbackTenant,
    WrongReadbackVersion,
    AlreadyRenamed,
    ReusedTag,
    ExpiringDelegation,
    Disabled,
    Guest,
    WrongAccount,
    GroupRemoved,
    PartialGroups,
    NoClearance,
    Reader,
    PermissionRemoved,
    Link,
    Unmapped,
    Expiring,
    Partial,
    Moved,
    OtherTenant,
    OtherVersion,
    RevokeAtDispatch,
    RemoveGroupAtDispatch,
    AfterWrite,
    LostAnswer,
    Precondition,
}

pub(super) struct Provider {
    signing: SigningKey<rsa::sha2::Sha256>,
    pub(super) fault: Fault,
    pub(super) discoveries: usize,
    pub(super) exchanges: usize,
    pub(super) file_reads: usize,
    pub(super) patches: usize,
    pub(super) effects: usize,
}

pub(super) fn claims(user: &str) -> Value {
    json!({
        "iss": format!("{LOGIN}/{TENANT}/v2.0"),"tid":TENANT,"oid":user,"sub":format!("subject-{user}"),
        "ver":"2.0","aud":AUDIENCE,"azp":CLIENT,"scp":"Norn.org_demo.dev","acct":0,
        "iat": NOW / 1000, "nbf": NOW / 1000, "exp":NOW / 1000 + 4200,
        "roles":["owner"],"groups":[REQUESTERS, REVIEWERS, CLEARED]
    })
}

impl Provider {
    pub(super) fn start(rt: &Runtime) -> io::Result<(Arc<Mutex<Self>>, SocketAddr)> {
        let private = rsa::PrivateKey::new(&mut Entropy, 2048).map_err(io::Error::other)?;
        let shared = Arc::new(Mutex::new(Self {
            signing: SigningKey::new(private),
            fault: Fault::None,
            discoveries: 0,
            exchanges: 0,
            file_reads: 0,
            patches: 0,
            effects: 0,
        }));
        let service = Router::new()
            .fallback(any(handle))
            .with_state(Arc::clone(&shared));
        let listener = rt.block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))?;
        let addr = listener.local_addr()?;
        let _server = rt.spawn(async move { axum::serve(listener, service).await });
        Ok((shared, addr))
    }

    pub(super) fn sign(&self, claims: &Value) -> String {
        self.sign_header(&json!({"alg":"RS256","typ":"JWT","kid":"sample"}), claims)
    }

    pub(super) fn sign_header(&self, header: &Value, claims: &Value) -> String {
        let header = URL_SAFE_NO_PAD.encode(header.to_string());
        let body = URL_SAFE_NO_PAD.encode(claims.to_string());
        let signed = format!("{header}.{body}");
        format!(
            "{signed}.{}",
            URL_SAFE_NO_PAD.encode(self.signing.sign(signed.as_bytes()).to_bytes())
        )
    }

    fn key_set(&self, tenant: &str) -> Value {
        let key = self.signing.as_ref();
        let issuer = if self.fault == Fault::ForeignKeyIssuer {
            CLIENT
        } else {
            tenant
        };
        let jwk = json!({"kid":"sample","kty":"RSA","use":"sig","alg":"RS256",
            "issuer":format!("{LOGIN}/{issuer}/v2.0"),
            "n":URL_SAFE_NO_PAD.encode(key.n_bytes()),"e":URL_SAFE_NO_PAD.encode(key.e_bytes())});
        if self.fault == Fault::AmbiguousKey {
            json!({"keys":[jwk,jwk]})
        } else {
            json!({"keys":[jwk]})
        }
    }

    fn exchange(&mut self, tenant: &str, body: &[u8]) -> Option<Value> {
        self.exchanges = self.exchanges.saturating_add(1);
        let fields = url::form_urlencoded::parse(body).collect::<BTreeMap<_, _>>();
        if fields.get("client_id")? != AUDIENCE
            || fields.get("client_secret")? != SECRET
            || fields.get("grant_type")? != "urn:ietf:params:oauth:grant-type:jwt-bearer"
            || fields.get("requested_token_use")? != "on_behalf_of"
            || fields.get("scope")?
                != "https://graph.microsoft.com/User.Read https://graph.microsoft.com/Files.SelectedOperations.Selected"
        {
            return None;
        }
        let jwt = fields.get("assertion")?;
        let body = URL_SAFE_NO_PAD.decode(jwt.split('.').nth(1)?).ok()?;
        let claims: Value = serde_json::from_slice(&body).ok()?;
        if claims.get("tid")?.as_str()? != tenant {
            return None;
        }
        let id = claims.get("oid")?.as_str()?;
        let scope = if let Fault::Scopes(scope) = self.fault {
            scope
        } else {
            "https://graph.microsoft.com/user.read https://graph.microsoft.com/Files.SelectedOperations.Selected"
        };
        let lifetime = if self.fault == Fault::ExpiringDelegation {
            1_u64
        } else {
            3600
        };
        Some(
            json!({"token_type":"Bearer","access_token":format!("delegated-{tenant}.{id}"),
            "scope":scope, "expires_in":lifetime}),
        )
    }

    fn groups(&self, caller: &str, body: &[u8]) -> Option<Value> {
        let query: Value = serde_json::from_slice(body).ok()?;
        if query != json!({"groupIds":[REQUESTERS,REVIEWERS,CLEARED]}) {
            return None;
        }
        if self.fault == Fault::PartialGroups {
            return Some(json!({"value":[REVIEWERS,CLEARED],"@odata.nextLink":"next"}));
        }
        let mut ids = Vec::new();
        if self.fault != Fault::GroupRemoved {
            ids.push(REVIEWERS);
            if caller == MAKER {
                ids.push(REQUESTERS);
            }
        }
        if self.fault != Fault::NoClearance {
            ids.push(CLEARED);
        }
        Some(json!({"value":ids}))
    }

    fn file(&self, tenant: &str) -> Value {
        let mut value = json!({
            "id":"item-a","file":{}, "name":"private.txt","eTag":"\"v1\"",
            "sharepointIds":{"tenantId":tenant},"parentReference":{"driveId":"b!demo","id":"parent-a"}
        });
        if self.effects != 0 || self.fault == Fault::AlreadyRenamed {
            value["name"] = json!("reviewed.txt");
            value["eTag"] = json!("\"v2\"");
        } else if self.fault == Fault::ReusedTag {
            value["name"] = json!("reviewed.txt");
        }
        if self.fault == Fault::Moved {
            value["parentReference"]["id"] = json!("other");
        } else if self.fault == Fault::OtherTenant {
            value["sharepointIds"]["tenantId"] = json!(CLIENT);
        } else if self.fault == Fault::OtherVersion {
            value["eTag"] = json!("\"v3\"");
        }
        value
    }

    fn permissions(&mut self, caller: &str) -> Value {
        let mut p = json!({"id":"permission-a","roles":["write"],"grantedToV2":{"user":{"id":caller}}, "expirationDateTime":"0001-01-01T00:00:00Z"});
        if self.fault == Fault::PermissionRemoved {
            return json!({"value":[]});
        }
        p["hasPassword"] = json!(self.fault == Fault::Password);
        if self.fault == Fault::Link {
            p["link"] = json!({"scope":"anonymous"});
        } else if self.fault == Fault::Expiring {
            p["expirationDateTime"] = json!("2025-01-01T00:00:00Z");
        } else if self.fault == Fault::Unmapped {
            return json!({"value":[p,{"id":"unknown-id","roles":["read"],
                "grantedToV2":{"user":{"id":REQUESTERS}}}]});
        } else if self.fault == Fault::Reader {
            p["roles"] = json!(["read"]);
        } else if self.fault == Fault::Partial {
            return json!({"value":[p], "@odata.nextLink":"next"});
        } else if self.fault == Fault::RevokeAtDispatch {
            self.fault = Fault::PermissionRemoved;
        } else if self.fault == Fault::RemoveGroupAtDispatch {
            self.fault = Fault::GroupRemoved;
        }
        json!({"value":[p]})
    }

    fn identity(&mut self, method: &Method, path: &str, body: &[u8]) -> Option<Value> {
        let tenant = path.strip_prefix('/')?.split('/').next()?;
        if !matches!(tenant, TENANT | OTHER) {
            return None;
        }
        if method == Method::GET
            && path == format!("/{tenant}/v2.0/.well-known/openid-configuration")
        {
            self.discoveries = self.discoveries.saturating_add(1);
            let issuer = if self.fault == Fault::InvalidIssuer {
                CLIENT
            } else {
                tenant
            };
            return Some(json!({
                "issuer": format!("{LOGIN}/{issuer}/v2.0"),
                "jwks_uri": format!("{LOGIN}/{tenant}/discovery/v2.0/keys")
            }));
        }
        if method == Method::GET && path == format!("/{tenant}/discovery/v2.0/keys") {
            return Some(self.key_set(tenant));
        }
        if method == Method::POST && path == format!("/{tenant}/oauth2/v2.0/token") {
            return self.exchange(tenant, body);
        }
        None
    }

    fn respond(
        &mut self,
        method: &Method,
        uri: &Uri,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Option<Value> {
        let path = uri.path();
        let Some(authorization) = headers.get("authorization") else {
            return self.identity(method, path, body);
        };
        let (tenant, caller) = authorization
            .to_str()
            .ok()?
            .strip_prefix("Bearer delegated-")?
            .split_once('.')?;
        if method == Method::GET
            && path == "/v1.0/me"
            && uri.query() == Some("$select=id,accountEnabled,userType")
        {
            if self.fault == Fault::UnknownAccountStatus {
                return Some(json!({"id":caller,"userType":"Member"}));
            }
            let id = if self.fault == Fault::WrongAccount {
                CLIENT
            } else {
                caller
            };
            let kind = if self.fault == Fault::Guest {
                "Guest"
            } else {
                "Member"
            };
            return Some(
                json!({"id":id,"accountEnabled":self.fault != Fault::Disabled,"userType":kind}),
            );
        }
        if method == Method::POST && path == "/v1.0/me/checkMemberGroups" {
            return self.groups(caller, body);
        }
        if method == Method::GET && path == PATH {
            self.file_reads = self.file_reads.saturating_add(1);
            if uri.query()
                != Some(
                    "$select=id,name,eTag,parentReference,sharepointIds,file,deleted,remoteItem,folder",
                )
            {
                return None;
            }
            let mut selected = self.file(tenant);
            if self.effects > 0 {
                if self.fault == Fault::WrongReadbackTenant {
                    selected["sharepointIds"]["tenantId"] = json!(CLIENT);
                } else if self.fault == Fault::WrongReadbackVersion {
                    selected["eTag"] = json!("\"v3\"");
                }
            }
            return Some(selected);
        }
        if method == Method::GET && path == format!("{PATH}/permissions") {
            return Some(self.permissions(caller));
        }
        if method == Method::PATCH && path == PATH {
            self.patches = self.patches.saturating_add(1);
            let change: Value = serde_json::from_slice(body).ok()?;
            if self.effects != 0
                || caller != super::REVIEWER
                || headers.get("if-match")? != "\"v1\""
                || change != json!({"name":"reviewed.txt"})
                || self.fault == Fault::Precondition
            {
                return None;
            }
            self.effects = self.effects.saturating_add(1);
            if self.fault == Fault::LostAnswer {
                return Some(json!({"id":"item-a"}));
            }
            if self.fault == Fault::AfterWrite {
                self.fault = Fault::GroupRemoved;
            }
            let mut reply = self.file(tenant);
            if self.fault == Fault::WrongReplyName {
                reply["name"] = json!("different.txt");
            }
            if self.fault == Fault::WrongReplyTenant {
                reply["sharepointIds"]["tenantId"] = json!(CLIENT);
            } else {
                let _omitted = reply.as_object_mut()?.remove("sharepointIds");
            }
            return Some(reply);
        }
        None
    }
}

async fn handle(
    State(shared): State<Arc<Mutex<Provider>>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(mut provider) = shared.lock() else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    if provider.fault == Fault::NoSelectedAccess && uri.path().starts_with(PATH) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Some(answer) = provider.respond(&method, &uri, &headers, &body) {
        let mut response = Json(answer).into_response();
        if uri.path().ends_with("/permissions") {
            let headers = response.headers_mut();
            if provider.fault == Fault::DuplicateAge {
                headers.append("age", http::HeaderValue::from_static("0"));
            }
            if matches!(provider.fault, Fault::DuplicateAge | Fault::Stale) {
                headers.append("age", http::HeaderValue::from_static("30"));
            } else if provider.fault == Fault::Warning {
                headers.append("warning", http::HeaderValue::from_static("110 cached"));
            } else if provider.fault == Fault::PartialRange {
                headers.append(
                    "content-range",
                    http::HeaderValue::from_static("bytes 0-19/42"),
                );
            }
        }
        return response;
    }
    StatusCode::PRECONDITION_FAILED.into_response()
}
