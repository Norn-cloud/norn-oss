#![doc = " Bounded, strict HTTP/1.1 wire codec and response helpers for `norn dev` and `norn serve`."]
#![doc = ""]
#![doc = " Enforces strict CRLF line endings, RFC 9110 header name tokens (rejecting"]
#![doc = " whitespace before `:`), ASCII-digit-only `Content-Length` with duplicate"]
#![doc = " refusal, `Transfer-Encoding` refusal, whole-request deadlines across all"]
#![doc = " reads, and distinct path vs query percent-decoding."]

use std::collections::BTreeMap;
use std::io::{BufRead as _, BufReader, ErrorKind, Read as _, Write as _};
use std::net::TcpStream;
use std::time::Instant;

use norn_api::refusal::Refusal;
#[cfg(test)]
pub(super) use norn_api::runtime::percent_decode_path;
pub(super) use norn_api::runtime::{HttpRequest, HttpResponse, percent_decode_query};
use serde_json::json;

#[doc = " Maximum accepted HTTP/1.1 request body size (2 MiB)."]
const MAX_BODY_BYTES: usize = norn_api::http_server::MAX_BODY_BYTES;
const MAX_HEAD_BYTES: usize = 16 * 1024;
const MAX_HEADERS: usize = 64;
const BODY_CHUNK: usize = 8 * 1024;

#[doc = " First value of lowercase header `name`."]
pub(super) fn single_header<'a>(
    headers: &'a BTreeMap<String, Vec<String>>,
    name: &str,
) -> Option<&'a str> {
    headers
        .get(name)
        .and_then(|values| values.first())
        .map(String::as_str)
}

#[doc = " Parse URL query string (`k=v&...`) with query percent-decoding (`+` -> space);"]
#[doc = " duplicate keys refuse."]
pub(super) fn parse_query(raw: &str) -> Result<BTreeMap<String, String>, String> {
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

#[doc = " Read one bounded, strict HTTP/1.1 request before `deadline`."]
pub(super) fn read_http_request(
    reader: &mut BufReader<&TcpStream>,
    deadline: Instant,
) -> Result<HttpRequest, HttpResponse> {
    let (method, target, headers) = read_head(reader, deadline)?;
    if headers.contains_key("transfer-encoding") {
        return Err(HttpResponse::refusal(&Refusal::invalid(
            "transfer-encoding is not supported; send content-length",
        )));
    }
    let content_length = parse_content_length(&headers)?;
    let (path, query) = target.split_once('?').unwrap_or((target.as_str(), ""));
    let max_body = norn_api::route_table::max_body_bytes(&method, path).min(MAX_BODY_BYTES);
    if content_length > max_body {
        return Err(synthetic_refusal(
            413,
            "request.too_large",
            "limit",
            "the request body exceeds the host bound",
            &format!("maximum allowed body is {max_body} bytes"),
        ));
    }
    let body = read_exact_body(reader, content_length, deadline)?;
    if Instant::now() >= deadline {
        return Err(request_timeout_response());
    }
    Ok(HttpRequest {
        method,
        path: path.to_owned(),
        query: query.to_owned(),
        headers,
        body,
    })
}

fn parse_content_length(headers: &BTreeMap<String, Vec<String>>) -> Result<usize, HttpResponse> {
    let Some(values) = headers.get("content-length") else {
        return Ok(0);
    };
    let [raw] = values.as_slice() else {
        return Err(HttpResponse::refusal(&Refusal::invalid(
            "duplicate content-length headers are not allowed",
        )));
    };
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(HttpResponse::refusal(&Refusal::invalid(
            "invalid content-length header: must be ASCII digits",
        )));
    }
    raw.parse::<usize>().map_err(|err| {
        HttpResponse::refusal(&Refusal::invalid(format!(
            "invalid content-length header: {err}"
        )))
    })
}

type ParsedHead = (String, String, BTreeMap<String, Vec<String>>);

fn read_head(
    reader: &mut BufReader<&TcpStream>,
    deadline: Instant,
) -> Result<ParsedHead, HttpResponse> {
    let mut total = 0_usize;
    let mut line_buf = Vec::new();
    let request_line = read_header_line(reader, &mut line_buf, &mut total, deadline)?;
    let (method, target) = parse_request_line(&request_line)?;
    let mut headers: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut count = 0_usize;
    loop {
        let line = read_header_line(reader, &mut line_buf, &mut total, deadline)?;
        if line.is_empty() {
            break;
        }
        count = count.saturating_add(1);
        if count > MAX_HEADERS {
            return Err(HttpResponse::refusal(&Refusal::invalid(
                "too many HTTP headers",
            )));
        }
        if line.starts_with([' ', '\t']) {
            return Err(HttpResponse::refusal(&Refusal::invalid(
                "obsolete folded HTTP headers are not allowed",
            )));
        }
        let Some((name, val)) = line.split_once(':') else {
            return Err(HttpResponse::refusal(&Refusal::invalid(
                "malformed HTTP header line",
            )));
        };
        if name.is_empty() || !name.bytes().all(is_tchar) {
            return Err(HttpResponse::refusal(&Refusal::invalid(
                "invalid HTTP header name (no whitespace before colon)",
            )));
        }
        if has_disallowed_header_value_byte(val) {
            return Err(HttpResponse::refusal(&Refusal::invalid(
                "HTTP header value contains control characters",
            )));
        }
        let lower = name.to_ascii_lowercase();
        let value = val.trim_matches([' ', '\t']).to_owned();
        headers.entry(lower).or_default().push(value);
    }
    Ok((method, target, headers))
}

fn parse_request_line(request_line: &str) -> Result<(String, String), HttpResponse> {
    let mut parts = request_line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(HttpResponse::refusal(&Refusal::invalid(
            "malformed HTTP/1.1 request line",
        )));
    };
    if method.is_empty() || !method.bytes().all(is_tchar) {
        return Err(HttpResponse::refusal(&Refusal::invalid(
            "invalid HTTP request method",
        )));
    }
    if !target.starts_with('/') || target.bytes().any(|b| b.is_ascii_control() || b == 0x7f) {
        return Err(HttpResponse::refusal(&Refusal::invalid(
            "invalid HTTP request target",
        )));
    }
    if !matches!(version, "HTTP/1.1" | "HTTP/1.0") {
        return Err(HttpResponse::refusal(&Refusal::invalid(
            "unsupported HTTP version",
        )));
    }
    Ok((method.to_owned(), target.to_owned()))
}

fn read_header_line(
    reader: &mut BufReader<&TcpStream>,
    buf: &mut Vec<u8>,
    total: &mut usize,
    deadline: Instant,
) -> Result<String, HttpResponse> {
    buf.clear();
    loop {
        update_read_deadline(reader.get_ref(), deadline)?;
        let available = match reader.fill_buf() {
            Ok(slice) => slice,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) if matches!(err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                return Err(request_timeout_response());
            }
            Err(err) => {
                return Err(HttpResponse::refusal(&Refusal::invalid(format!(
                    "unreadable head: {err}"
                ))));
            }
        };
        if available.is_empty() {
            return Err(HttpResponse::refusal(&Refusal::invalid(
                "unexpected EOF while reading HTTP request head",
            )));
        }
        let remaining_cap = MAX_HEAD_BYTES.saturating_sub(*total).saturating_add(1);
        let take_len = match available.iter().position(|&b| b == b'\n') {
            Some(pos) => pos.saturating_add(1).min(remaining_cap),
            None => available.len().min(remaining_cap),
        };
        if let Some(chunk) = available.get(..take_len) {
            buf.extend_from_slice(chunk);
        }
        reader.consume(take_len);
        *total = total.saturating_add(take_len);
        if *total > MAX_HEAD_BYTES {
            return Err(HttpResponse::refusal(&Refusal::invalid(
                "HTTP request head exceeds 16 KiB bound",
            )));
        }
        if buf.ends_with(b"\n") {
            break;
        }
    }
    let Ok(text) = std::str::from_utf8(buf) else {
        return Err(HttpResponse::refusal(&Refusal::invalid(
            "HTTP head is not valid UTF-8",
        )));
    };
    let Some(line) = text.strip_suffix("\r\n") else {
        return Err(HttpResponse::refusal(&Refusal::invalid(
            "HTTP/1.1 lines must end with CRLF",
        )));
    };
    if line.contains('\r') {
        return Err(HttpResponse::refusal(&Refusal::invalid(
            "bare CR is not allowed in HTTP/1.1 head",
        )));
    }
    Ok(line.to_owned())
}

fn read_exact_body(
    reader: &mut BufReader<&TcpStream>,
    length: usize,
    deadline: Instant,
) -> Result<String, HttpResponse> {
    let mut body = Vec::with_capacity(length.min(BODY_CHUNK));
    let mut chunk = vec![0_u8; BODY_CHUNK];
    while body.len() < length {
        update_read_deadline(reader.get_ref(), deadline)?;
        let want = length.saturating_sub(body.len()).min(BODY_CHUNK);
        let Some(slice) = chunk.get_mut(..want) else {
            break;
        };
        match reader.read(slice) {
            Ok(0) => {
                return Err(HttpResponse::refusal(&Refusal::invalid(
                    "request body shorter than content-length",
                )));
            }
            Ok(n) => {
                if let Some(filled) = slice.get(..n) {
                    body.extend_from_slice(filled);
                }
            }
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(err) if matches!(err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                return Err(request_timeout_response());
            }
            Err(err) => {
                return Err(HttpResponse::refusal(&Refusal::invalid(format!(
                    "failed reading request body: {err}"
                ))));
            }
        }
    }
    let Ok(decoded) = String::from_utf8(body) else {
        return Err(HttpResponse::refusal(&Refusal::invalid(
            "request body is not valid UTF-8",
        )));
    };
    Ok(decoded)
}

fn update_read_deadline(stream: &TcpStream, deadline: Instant) -> Result<(), HttpResponse> {
    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
        return Err(request_timeout_response());
    };
    if remaining.is_zero() {
        return Err(request_timeout_response());
    }
    stream
        .set_read_timeout(Some(remaining))
        .map_err(|_err| request_timeout_response())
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

#[doc = " Write one HTTP/1.1 response with `connection: close`, omitting body and"]
#[doc = " `content-length` for `204` and `304` responses."]
pub(super) fn write_http_response(
    mut stream: &TcpStream,
    response: &HttpResponse,
) -> std::io::Result<()> {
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
    let body_bytes = if no_body {
        ""
    } else {
        let _written = write!(head, "content-length: {}\r\n", response.body.len());
        response.body.as_str()
    };
    head.push_str("connection: close\r\n\r\n");

    let mut wire = Vec::with_capacity(head.len().saturating_add(body_bytes.len()));
    wire.extend_from_slice(head.as_bytes());
    wire.extend_from_slice(body_bytes.as_bytes());
    stream.write_all(&wire)?;
    stream.flush()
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

#[doc = " Construct a synthetic `norn/refusal@2` HTTP response."]
pub(super) fn synthetic_refusal(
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
        "retryable": status >= 500,
    })
    .to_string();
    HttpResponse::json(status, body)
}

#[doc = " Return a `408 Request Timeout` refusal document."]
fn request_timeout_response() -> HttpResponse {
    synthetic_refusal(
        408,
        "request.timeout",
        "limit",
        "request timed out",
        "the HTTP request did not complete within the host deadline",
    )
}

#[doc = " Return a `405 Method Not Allowed` refusal with an `Allow` header."]
pub(super) fn method_not_allowed(allowed: &str) -> HttpResponse {
    HttpResponse::method_not_allowed(allowed)
}
