use axum::body::Body;
use axum::extract::Request;
use axum::response::Response;
use futures_util::{Sink, SinkExt as _, StreamExt as _};
use http::{HeaderMap, HeaderValue, StatusCode};
use hyper_util::rt::TokioIo;
use norn_api::live::{CHANGES_PROTOCOL, MAX_MESSAGE, SNAPSHOTS_PROTOCOL, SUBSCRIBE_PATH};
use norn_api::scope::CellScope;
use rivetkit::client::RawWebSocket;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};

use crate::actor::CELL_HEADER;
use crate::live::Hello;
use crate::router::cell_name;

const MAX_ANSWER: usize = 16 * 1_024 * 1_024;

type Browser = WebSocketStream<TokioIo<hyper::upgrade::Upgraded>>;

pub(crate) struct Opening {
    accept: String,
    protocol: Option<&'static str>,
}

fn lists(headers: &HeaderMap, name: &str, wanted: &str) -> bool {
    headers
        .get_all(name)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|value| value.trim().eq_ignore_ascii_case(wanted))
}

pub(crate) fn opening(method: &http::Method, path: &str, headers: &HeaderMap) -> Option<Opening> {
    let asked = method == http::Method::GET
        && path == SUBSCRIBE_PATH
        && lists(headers, "upgrade", "websocket")
        && lists(headers, "connection", "upgrade")
        && lists(headers, "sec-websocket-version", "13");
    let key = headers.get("sec-websocket-key").filter(|_| asked)?;
    Some(Opening {
        accept: derive_accept_key(key.as_bytes()),
        protocol: [CHANGES_PROTOCOL, SNAPSHOTS_PROTOCOL]
            .into_iter()
            .find(|protocol| lists(headers, "sec-websocket-protocol", protocol)),
    })
}

pub(crate) async fn relay(
    mut request: Request,
    opening: Opening,
    mut cell: RawWebSocket,
    forwarded: &HeaderMap,
    scope: &CellScope,
) -> Option<Response> {
    let mut headers = std::collections::BTreeMap::<String, Vec<String>>::new();
    for (name, value) in forwarded {
        let held = headers.entry(name.as_str().to_owned()).or_default();
        held.push(value.to_str().ok()?.to_owned());
    }
    let named = headers.get(CELL_HEADER)?;
    if !crate::live_delivery::names_one_cell(named.len(), named.first()?, &cell_name(scope)) {
        return None;
    }
    let hello = Hello {
        headers,
        protocol: opening.protocol.map(str::to_owned),
    };
    let hello = serde_json::to_string(&hello).ok()?;
    cell.send(Message::text(hello)).await.ok()?;
    let upgrade = hyper::upgrade::on(&mut request);
    tokio::spawn(async move {
        if let Ok(upgraded) = upgrade.await {
            let limits = WebSocketConfig::default()
                .max_message_size(Some(MAX_MESSAGE))
                .max_frame_size(Some(MAX_MESSAGE));
            let browser = WebSocketStream::from_raw_socket(
                TokioIo::new(upgraded),
                Role::Server,
                Some(limits),
            )
            .await;
            carry(browser, cell).await;
        }
    });
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::SWITCHING_PROTOCOLS;
    let out = response.headers_mut();
    out.insert("upgrade", HeaderValue::from_static("websocket"));
    out.insert("connection", HeaderValue::from_static("Upgrade"));
    out.insert(
        "sec-websocket-accept",
        HeaderValue::from_str(&opening.accept).ok()?,
    );
    if let Some(protocol) = opening.protocol {
        out.insert("sec-websocket-protocol", HeaderValue::from_static(protocol));
    }
    Some(response)
}

async fn pass<S>(to: &mut S, message: Message, limit: usize) -> bool
where
    S: Sink<Message> + Unpin,
{
    let data = matches!(message, Message::Text(_) | Message::Binary(_));
    if !crate::live_delivery::passes(data, message.len(), limit) {
        return !data;
    }
    to.send(message).await.is_ok()
}

async fn carry(mut browser: Browser, mut cell: RawWebSocket) {
    let mut last = None;
    let mut open = true;
    while open {
        let (arrived, asked) = tokio::select! {
            asked = browser.next() => (asked, true),
            answered = cell.next() => (answered, false),
        };
        open = match arrived {
            Some(Ok(Message::Close(frame))) => {
                last = frame.filter(|_| !asked);
                false
            }
            Some(Ok(message)) if asked => pass(&mut cell, message, MAX_MESSAGE).await,
            Some(Ok(message)) => pass(&mut browser, message, MAX_ANSWER).await,
            Some(Err(_)) | None => false,
        };
    }
    let _closed = cell.close(None).await;
    let _closed = browser.close(last).await;
}
