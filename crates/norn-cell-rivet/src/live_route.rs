use std::os::fd::AsFd as _;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::Request;
use axum::response::Response;
use futures_util::{Sink, SinkExt as _, StreamExt as _};
use http::{HeaderMap, HeaderValue, StatusCode};
use hyper_util::rt::TokioIo;
use hyper_util::server::conn::auto::upgrade::downcast;
use norn_api::live::{CHANGES_PROTOCOL, MAX_MESSAGE, SUBSCRIBE_PATH};
use norn_api::scope::CellScope;
use norn_api::ws_relay::{self, Links, Longest, say_hello};
use rivetkit::client::RawWebSocket;
use tokio::net::TcpStream;
use tokio::time::{Instant, MissedTickBehavior, interval, timeout};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use crate::actor::CELL_HEADER;
use crate::live::Hello;
use crate::router::cell_name;

const MAX_ANSWER: usize = 16 * 1_024 * 1_024;
const OPEN_WITHIN: Duration = Duration::from_secs(10);
const WRITE_WITHIN: Duration = Duration::from_secs(60);
const CLOSE_WITHIN: Duration = Duration::from_secs(5);
const PROBE_EVERY: Duration = Duration::from_secs(20);
const SILENT_FOR: Duration = Duration::from_secs(90);

type Browser = WebSocketStream<TokioIo<hyper::upgrade::Upgraded>>;

enum Link {
    Plain(TcpStream),
    Framed(Box<RawWebSocket>),
}

pub(crate) struct Opening {
    accept: String,
}

pub(crate) enum Asked {
    Answer,
    Unsupported,
    Live(Opening),
}

fn lists(headers: &HeaderMap, name: &str, wanted: &str) -> bool {
    headers
        .get_all(name)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .any(|value| value.trim().eq_ignore_ascii_case(wanted))
}

pub(crate) fn asked(method: &http::Method, path: &str, headers: &HeaderMap) -> Asked {
    let live = method == http::Method::GET
        && path == SUBSCRIBE_PATH
        && lists(headers, "upgrade", "websocket")
        && lists(headers, "connection", "upgrade")
        && lists(headers, "sec-websocket-version", "13");
    let Some(key) = headers.get("sec-websocket-key").filter(|_| live) else {
        return Asked::Answer;
    };
    if !lists(headers, "sec-websocket-protocol", CHANGES_PROTOCOL) {
        return Asked::Unsupported;
    }
    Asked::Live(Opening {
        accept: derive_accept_key(key.as_bytes()),
    })
}

pub(crate) async fn relay(
    mut request: Request,
    opening: Opening,
    cell: impl Future<Output = Option<RawWebSocket>>,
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
    let hello = serde_json::to_string(&Hello { headers }).ok()?;
    let opened = async {
        let mut cell = cell.await?;
        if let MaybeTlsStream::Plain(link) = cell.get_ref() {
            link.set_nodelay(true).ok()?;
            let link = TcpStream::from_std(link.as_fd().try_clone_to_owned().ok()?.into()).ok()?;
            drop(cell);
            say_hello(&link, &hello).await.ok()?;
            return Some(Link::Plain(link));
        }
        if let MaybeTlsStream::Rustls(link) = cell.get_ref() {
            link.get_ref().0.set_nodelay(true).ok()?;
        }
        cell.send(Message::text(hello)).await.ok()?;
        Some(Link::Framed(Box::new(cell)))
    };
    let cell = timeout(OPEN_WITHIN, opened).await.ok()??;
    let upgrade = hyper::upgrade::on(&mut request);
    tokio::spawn(async move {
        let Ok(upgraded) = upgrade.await else {
            return;
        };
        let (upgraded, cell) = match cell {
            Link::Framed(cell) => (upgraded, *cell),
            Link::Plain(cell) => match downcast::<TokioIo<TcpStream>>(upgraded) {
                Ok(parts) => {
                    let links = Links {
                        browser: parts.io.into_inner(),
                        early: parts.read_buf.to_vec(),
                        cell,
                    };
                    let longest = Longest {
                        question: MAX_MESSAGE,
                        answer: MAX_ANSWER,
                    };
                    ws_relay::relay(links, &longest).await;
                    return;
                }
                Err(upgraded) => {
                    let link = MaybeTlsStream::Plain(cell);
                    let cell = WebSocketStream::from_raw_socket(link, Role::Client, None).await;
                    (upgraded, cell)
                }
            },
        };
        let limits = WebSocketConfig::default()
            .max_message_size(Some(MAX_MESSAGE))
            .max_frame_size(Some(MAX_MESSAGE));
        let browser =
            WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, Some(limits))
                .await;
        carry(browser, cell).await;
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
    out.insert(
        "sec-websocket-protocol",
        HeaderValue::from_static(CHANGES_PROTOCOL),
    );
    Some(response)
}

async fn pass<S>(to: &mut S, message: Message, limit: usize) -> bool
where
    S: Sink<Message> + Unpin,
{
    let data = matches!(
        message,
        Message::Text(_) | Message::Binary(_) | Message::Ping(_)
    );
    if !crate::live_delivery::passes(data, message.len(), limit) {
        return false;
    }
    timeout(WRITE_WITHIN, to.send(message))
        .await
        .is_ok_and(|written| written.is_ok())
}

async fn carry(mut browser: Browser, mut cell: RawWebSocket) {
    let mut last = None;
    let mut probe = interval(PROBE_EVERY);
    probe.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let (mut heard_browser, mut heard_cell) = (Instant::now(), Instant::now());
    let mut open = true;
    while open {
        let (arrived, asked) = tokio::select! {
            _tick = probe.tick() => {
                open = heard_browser.elapsed() < SILENT_FOR
                    && heard_cell.elapsed() < SILENT_FOR
                    && pass(&mut browser, Message::Ping(Bytes::new()), MAX_MESSAGE).await;
                continue;
            }
            asked = browser.next() => (asked, true),
            answered = cell.next() => (answered, false),
        };
        if asked {
            heard_browser = Instant::now();
        } else {
            heard_cell = Instant::now();
        }
        open = match arrived {
            Some(Ok(Message::Close(frame))) => {
                last = frame.filter(|_| !asked);
                false
            }
            Some(Ok(Message::Ping(_) | Message::Pong(_) | Message::Frame(_))) => true,
            Some(Ok(message)) if asked => pass(&mut cell, message, MAX_MESSAGE).await,
            Some(Ok(message)) => pass(&mut browser, message, MAX_ANSWER).await,
            Some(Err(_)) | None => false,
        };
    }
    let _closed = timeout(CLOSE_WITHIN, cell.close(None)).await;
    let _closed = timeout(CLOSE_WITHIN, browser.close(last)).await;
}
