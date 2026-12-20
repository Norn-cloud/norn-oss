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

use super::{AUDIENCE, CLEARED, CLIENT, MAKER, NOW, REQUESTERS, REVIEWERS, TENANT};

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
    MissingScope,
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
    pub(super) exchanges: usize,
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
            exchanges: 0,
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
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT","kid":"sample"}"#);
        let body = URL_SAFE_NO_PAD.encode(claims.to_string());
        let signed = format!("{header}.{body}");
        format!(
            "{signed}.{}",
            URL_SAFE_NO_PAD.encode(self.signing.sign(signed.as_bytes()).to_bytes())
        )
    }

    fn key_set(&self) -> Value {
        let key = self.signing.as_ref();
        let jwk = json!({"kid":"sample","kty":"RSA","use":"sig","alg":"RS256",
            "n":URL_SAFE_NO_PAD.encode(key.n_bytes()),"e":URL_SAFE_NO_PAD.encode(key.e_bytes())});
        if self.fault == Fault::AmbiguousKey {
            json!({"keys":[jwk,jwk]})
        } else {
            json!({"keys":[jwk]})
        }
    }

    fn exchange(&mut self, body: &[u8]) -> Option<Value> {
        self.exchanges = self.exchanges.saturating_add(1);
        let fields = url::form_urlencoded::parse(body).collect::<BTreeMap<_, _>>();
        if fields.get("client_id")? != AUDIENCE
            || fields.get("client_secret")? != SECRET
            || fields.get("grant_type")? != "urn:ietf:params:oauth:grant-type:jwt-bearer"
            || fields.get("requested_token_use")? != "on_behalf_of"
            || fields.get("scope")?
                != "https://graph.microsoft.com/User.Read https://graph.microsoft.com/Files.ReadWrite"
        {
            return None;
        }
        let jwt = fields.get("assertion")?;
        let body = URL_SAFE_NO_PAD.decode(jwt.split('.').nth(1)?).ok()?;
        let claims: Value = serde_json::from_slice(&body).ok()?;
        let id = claims.get("oid")?.as_str()?;
        let scope = if self.fault == Fault::MissingScope {
            "User.Read"
        } else {
            "Files.ReadWrite User.Read"
        };
        let lifetime = if self.fault == Fault::ExpiringDelegation {
            1_u64
        } else {
            3600
        };
        Some(
            json!({"token_type":"Bearer","access_token":format!("delegated-{id}"),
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

    fn file(&self) -> Value {
        let mut value = json!({
            "id":"item-a","file":{}, "name":"private.txt","eTag":"\"v1\"",
            "sharepointIds":{"tenantId":TENANT},"parentReference":{"driveId":"b!demo","id":"parent-a"}
        });
        if self.effects != 0 {
            value["name"] = json!("reviewed.txt");
            value["eTag"] = json!("\"v2\"");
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
        if self.fault == Fault::Link {
            p["link"] = json!({"scope":"anonymous"});
        } else if self.fault == Fault::Expiring {
            p["expirationDateTime"] = json!("2025-01-01T00:00:00Z");
        } else if self.fault == Fault::Unmapped {
            p["grantedToV2"]["user"]["id"] = json!(REQUESTERS);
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

    fn respond(
        &mut self,
        method: &Method,
        uri: &Uri,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Option<Value> {
        let path = uri.path();
        let authorization = headers.get("authorization");
        if authorization.is_none() {
            if method == Method::GET
                && path == format!("/{TENANT}/v2.0/.well-known/openid-configuration")
            {
                let issuer = if self.fault == Fault::InvalidIssuer {
                    CLIENT
                } else {
                    TENANT
                };
                return Some(
                    json!({"issuer":format!("{LOGIN}/{issuer}/v2.0"),"jwks_uri":format!("{LOGIN}/{TENANT}/discovery/v2.0/keys")}),
                );
            }
            if method == Method::GET && path == format!("/{TENANT}/discovery/v2.0/keys") {
                return Some(self.key_set());
            }
            if method == Method::POST && path == format!("/{TENANT}/oauth2/v2.0/token") {
                return self.exchange(body);
            }
        }
        let caller = authorization?
            .to_str()
            .ok()?
            .strip_prefix("Bearer delegated-")?;
        if method == Method::GET && path == "/v1.0/me" {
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
            return Some(self.file());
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
            return Some(self.file());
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
    if let Some(answer) = provider.respond(&method, &uri, &headers, &body) {
        return Json(answer).into_response();
    }
    StatusCode::PRECONDITION_FAILED.into_response()
}
