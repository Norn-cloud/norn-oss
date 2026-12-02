use http::StatusCode;
use norn_cell::ForkPin;
use norn_cell::compute::ForkQuestionResult;
use serde_json::Value;

use crate::objects::NornQueriedRecord;
use crate::refusal::Refusal;
use crate::scope::ScopeQuery;

pub trait RemoteWorlds: Send + Sync {
    fn fork(&self, pin: &ForkPin) -> Result<String, Refusal>;

    fn forward(&self, handle: &str, request: &Forwarded<'_>) -> Result<(u16, String), Refusal>;

    fn discard(&self, handle: &str) -> Result<(), Refusal>;
}

#[derive(Debug, Clone, Copy)]
pub struct Forwarded<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub query: &'a str,
    pub authorization: Option<&'a str>,
    pub body: &'a str,
}

pub(crate) enum RemoteSeen {
    Denied,
    Read(Box<NornQueriedRecord>),
}

fn encoded(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let digit = |nibble: u8| {
        HEX.get(usize::from(nibble))
            .copied()
            .map_or('0', char::from)
    };
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(digit(byte >> 4));
            out.push(digit(byte & 0x0f));
        }
    }
    out
}

fn scope_query(scope: &ScopeQuery) -> String {
    format!(
        "orgId={}&environmentId={}",
        encoded(scope.org_id.as_deref().unwrap_or_default()),
        encoded(scope.environment_id.as_deref().unwrap_or_default())
    )
}

pub(crate) fn remote_refusal(status: u16, body: &str) -> Refusal {
    let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let text = |name: &str| {
        parsed
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let code = text("code");
    if code.is_empty() {
        return Refusal::host(format!("the scenario world answered {status}"));
    }
    Refusal::new(
        StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
        &code,
        text("message"),
        text("explanation"),
    )
}

pub(crate) fn remote_seen(
    remote: &dyn RemoteWorlds,
    handle: &str,
    (scope, authorization): (&ScopeQuery, Option<&str>),
    (object_type, id): (&str, &str),
) -> Result<RemoteSeen, Refusal> {
    let path = format!("/v1/objects/{}/{}", encoded(object_type), encoded(id));
    let query = scope_query(scope);
    let (status, body) = remote.forward(
        handle,
        &Forwarded {
            method: "GET",
            path: &path,
            query: &query,
            authorization,
            body: "",
        },
    )?;
    match status {
        200 => {
            let record: NornQueriedRecord = serde_json::from_str(&body).map_err(Refusal::host)?;
            Ok(if record.withheld {
                RemoteSeen::Denied
            } else {
                RemoteSeen::Read(Box::new(record))
            })
        }
        403 | 404 => Ok(RemoteSeen::Denied),
        other => Err(remote_refusal(other, &body)),
    }
}

pub(crate) fn remote_answer(
    remote: &dyn RemoteWorlds,
    handle: &str,
    (scope, authorization): (&ScopeQuery, Option<&str>),
    question: &str,
) -> Result<ForkQuestionResult, Refusal> {
    let path = format!("/v1/questions/{}/answer", encoded(question));
    let query = scope_query(scope);
    let (status, body) = remote.forward(
        handle,
        &Forwarded {
            method: "GET",
            path: &path,
            query: &query,
            authorization,
            body: "",
        },
    )?;
    if status != 200 {
        return Err(remote_refusal(status, &body));
    }
    serde_json::from_str(&body).map_err(Refusal::host)
}
