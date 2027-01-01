use std::collections::BTreeMap;

use serde_json::json;

use crate::refusal::Refusal;
use crate::runtime::{HttpRequest, HttpResponse, percent_decode_query};

const MAX_HEAD_BYTES: usize = 16 * 1024;
const MAX_HEADERS: usize = 64;
const BODY_CHUNK: usize = 8 * 1024;

pub fn single_header<'a>(
    headers: &'a BTreeMap<String, Vec<String>>,
    name: &str,
) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|values| values.first())
        .map(String::as_str)
}

#[must_use]
pub fn is_websocket_upgrade(headers: &BTreeMap<String, Vec<String>>) -> bool {
    single_header(headers, "upgrade")
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("websocket"))
}

pub fn parse_query(raw: &str) -> Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::new();
    if raw.is_empty() {
        return Ok(map);
    }
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let key = percent_decode_query(k)?;
        let val = percent_decode_query(v)?;
        if map.insert(key.clone(), val).is_some() {
            return Err(format!("duplicate query parameter `{key}`"));
        }
    }
    Ok(map)
}

const TOO_LONG: &str = "HTTP request head exceeds 16 KiB bound";

#[derive(Debug)]
pub struct Arrived {
    pub request: HttpRequest,
    pub keeps_open: bool,
    pub bytes: usize,
}

#[derive(Debug)]
pub enum Progress {
    More,
    Done(Arrived),
}

struct Start {
    method: String,
    target: String,
    keeps_open: bool,
}

#[derive(Default)]
pub struct RequestReader {
    total: usize,
    count: usize,
    line: Vec<u8>,
    start: Option<Start>,
    headers: BTreeMap<String, Vec<String>>,
    body: Option<(usize, Vec<u8>)>,
    asks_head: bool,
}

impl RequestReader {
    pub fn read(&mut self, input: &mut &[u8]) -> Result<Progress, HttpResponse> {
        if self.body.is_some() {
            return self.read_body(input);
        }
        while !input.is_empty() {
            let most = MAX_HEAD_BYTES.saturating_sub(self.total).saturating_add(1);
            let line = input.iter().position(|&byte| byte == b'\n');
            let size = line
                .map_or(input.len(), |place| place.saturating_add(1))
                .min(most);
            let (now, later) = input.split_at(size);
            *input = later;
            self.total = self.total.saturating_add(size);
            if self.total > MAX_HEAD_BYTES {
                return Err(invalid(TOO_LONG));
            }
            if !now.ends_with(b"\n") {
                self.line.extend_from_slice(now);
                break;
            }
            let mut held = std::mem::take(&mut self.line);
            let ends = if held.is_empty() {
                self.read_line(now)?
            } else {
                held.extend_from_slice(now);
                self.read_line(&held)?
            };
            if ends {
                let length = self.body_length()?;
                let body = Vec::with_capacity(length.min(BODY_CHUNK));
                self.body = Some((length, body));
                return self.read_body(input);
            }
        }
        Ok(Progress::More)
    }

    #[must_use]
    pub const fn asks_head(&self) -> bool {
        self.asks_head
    }

    #[must_use]
    pub fn held_bytes(&self) -> usize {
        let body = self.body.as_ref().map_or(0, |(_, body)| body.len());
        self.total.saturating_add(body)
    }

    #[must_use]
    pub fn cut_off(&self) -> HttpResponse {
        invalid(if self.body.is_some() {
            "request body shorter than content-length"
        } else {
            "unexpected EOF while reading HTTP request head"
        })
    }

    fn read_line(&mut self, bytes: &[u8]) -> Result<bool, HttpResponse> {
        let text =
            std::str::from_utf8(bytes).map_err(|_err| invalid("HTTP head is not valid UTF-8"))?;
        let line = text
            .strip_suffix("\r\n")
            .ok_or_else(|| invalid("HTTP/1.1 lines must end with CRLF"))?;
        if line.contains('\r') {
            return Err(invalid("bare CR is not allowed in HTTP/1.1 head"));
        }
        if self.start.is_none() {
            let start = parse_request_line(line)?;
            self.asks_head = start.method == "HEAD";
            self.start = Some(start);
            return Ok(false);
        }
        if line.is_empty() {
            return Ok(true);
        }
        self.count = self.count.saturating_add(1);
        if self.count > MAX_HEADERS {
            return Err(invalid("too many HTTP headers"));
        }
        let (name, value) = parse_header_line(line)?;
        self.headers.entry(name).or_default().push(value);
        Ok(false)
    }

    fn body_length(&self) -> Result<usize, HttpResponse> {
        if self.headers.contains_key("transfer-encoding") {
            return Err(invalid(
                "transfer-encoding is not supported; send content-length",
            ));
        }
        let length = parse_content_length(&self.headers)?;
        let (method, target) = self
            .start
            .as_ref()
            .map_or(("", ""), |start| (&start.method, &start.target));
        let path = target.split_once('?').map_or(target, |(path, _)| path);
        let most = crate::route_table::http_body_bytes(method, path);
        if length > most {
            return Err(synthetic_refusal(
                413,
                "request.too_large",
                "limit",
                "the request body exceeds the host bound",
                &format!("maximum allowed body is {most} bytes"),
            ));
        }
        Ok(length)
    }

    fn read_body(&mut self, input: &mut &[u8]) -> Result<Progress, HttpResponse> {
        let Some((length, body)) = &mut self.body else {
            return Ok(Progress::More);
        };
        let size = length.saturating_sub(body.len()).min(input.len());
        let (now, later) = input.split_at(size);
        *input = later;
        body.extend_from_slice(now);
        if body.len() < *length {
            return Ok(Progress::More);
        }
        let bytes = self.held_bytes();
        let Self {
            start,
            headers,
            body,
            asks_head,
            ..
        } = std::mem::take(self);
        self.asks_head = asks_head;
        let (Some(start), Some((_, body))) = (start, body) else {
            return Err(invalid("malformed HTTP/1.1 request line"));
        };
        let body =
            String::from_utf8(body).map_err(|_err| invalid("request body is not valid UTF-8"))?;
        let (path, query) = start
            .target
            .split_once('?')
            .unwrap_or((start.target.as_str(), ""));
        let closes = headers.get("connection").is_some_and(|values| {
            values
                .iter()
                .flat_map(|value| value.split(','))
                .any(|token| token.trim().eq_ignore_ascii_case("close"))
        });
        Ok(Progress::Done(Arrived {
            keeps_open: start.keeps_open && !closes,
            bytes,
            request: HttpRequest {
                path: path.to_owned(),
                query: query.to_owned(),
                method: start.method,
                headers,
                body,
            },
        }))
    }
}

fn invalid(explanation: impl Into<String>) -> HttpResponse {
    HttpResponse::refusal(&Refusal::invalid(explanation))
}

fn parse_content_length(headers: &BTreeMap<String, Vec<String>>) -> Result<usize, HttpResponse> {
    let Some(values) = headers.get("content-length") else {
        return Ok(0);
    };
    let [raw] = values.as_slice() else {
        return Err(invalid("duplicate content-length headers are not allowed"));
    };
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid(
            "invalid content-length header: must be ASCII digits",
        ));
    }
    raw.parse::<usize>().map_err(|err| {
        HttpResponse::refusal(&Refusal::invalid(format!(
            "invalid content-length header: {err}"
        )))
    })
}

fn parse_header_line(line: &str) -> Result<(String, String), HttpResponse> {
    if line.starts_with([' ', '\t']) {
        return Err(invalid("obsolete folded HTTP headers are not allowed"));
    }
    let (name, value) = line
        .split_once(':')
        .ok_or_else(|| invalid("malformed HTTP header line"))?;
    if name.is_empty() || !name.bytes().all(is_tchar) {
        return Err(invalid(
            "invalid HTTP header name (no whitespace before colon)",
        ));
    }
    if has_disallowed_header_value_byte(value) {
        return Err(invalid("HTTP header value contains control characters"));
    }
    let value = value.trim_matches([' ', '\t']);
    Ok((name.to_ascii_lowercase(), value.to_owned()))
}

fn parse_request_line(request_line: &str) -> Result<Start, HttpResponse> {
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(invalid("malformed HTTP/1.1 request line"));
    };
    if method.is_empty() || !method.bytes().all(is_tchar) {
        return Err(invalid("invalid HTTP request method"));
    }
    if !target.starts_with('/') || target.bytes().any(|b| b.is_ascii_control() || b == 0x7f) {
        return Err(invalid("invalid HTTP request target"));
    }
    if !matches!(version, "HTTP/1.1" | "HTTP/1.0") {
        return Err(invalid("unsupported HTTP version"));
    }
    Ok(Start {
        method: method.to_owned(),
        target: target.to_owned(),
        keeps_open: version == "HTTP/1.1" && method != "HEAD",
    })
}

const fn is_tchar(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

fn has_disallowed_header_value_byte(value: &str) -> bool {
    value.bytes().any(|b| b == 0x7f || (b < 0x20 && b != b'\t'))
}

#[must_use]
pub fn response_head(
    response: &HttpResponse,
    (keeps_open, asks_head): (bool, bool),
) -> (String, &str) {
    use std::fmt::Write as _;

    let reason = status_reason(response.status);
    let no_body = matches!(response.status, 204 | 304);
    let mut head = format!("HTTP/1.1 {} {reason}\r\n", response.status);
    let mut has_content_type = false;
    let mut has_cache_control = false;
    for (name, value) in &response.headers {
        let lower = name.to_ascii_lowercase();
        if matches!(lower.as_str(), "content-length" | "connection") {
            continue;
        }
        if lower == "content-type" {
            has_content_type = true;
        } else if lower == "cache-control" {
            has_cache_control = true;
        }
        let _written = write!(head, "{lower}: {value}\r\n");
    }
    if !has_content_type && !no_body {
        head.push_str("content-type: application/json\r\n");
    }
    if !has_cache_control {
        head.push_str("cache-control: no-store\r\n");
    }
    if !no_body {
        let _written = write!(head, "content-length: {}\r\n", response.body.len());
    }
    if !keeps_open {
        head.push_str("connection: close\r\n");
    }
    head.push_str("\r\n");
    let hides_body = no_body || asks_head;
    (head, if hides_body { "" } else { &response.body })
}

const fn status_reason(status: u16) -> &'static str {
    match status {
        101 => "Switching Protocols",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        413 => "Payload Too Large",
        422 => "Unprocessable Content",
        426 => "Upgrade Required",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

#[must_use]
pub fn synthetic_refusal(
    status: u16,
    code: &str,
    category: &str,
    message: &str,
    explanation: &str,
) -> HttpResponse {
    let body = json!({
        "format": "norn/refusal@2",
        "code": code,
        "category": category,
        "message": message,
        "explanation": explanation,
        "retryable": status == 503,
    })
    .to_string();
    HttpResponse::json(status, body)
}

#[must_use]
pub fn unfinished_response() -> HttpResponse {
    synthetic_refusal(
        500,
        "host.unfinished",
        "internal",
        "the server stopped while it was answering",
        "the request may have been carried out; check its result before sending it again",
    )
}

#[must_use]
pub fn request_timeout_response() -> HttpResponse {
    synthetic_refusal(
        408,
        "request.timeout",
        "limit",
        "request timed out",
        "the HTTP request did not complete within the host deadline",
    )
}
