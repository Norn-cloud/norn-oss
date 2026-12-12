//! Bounded HTTP/1.1 request-head reader shared by `dev` and `olapd`.

use std::io::{BufRead, Read as _};

/// Longest accepted request head (request line plus headers), in bytes.
pub(crate) const MAX_HEAD_BYTES: usize = 16 * 1024;
const INITIAL_HEADER_SLOTS: usize = 64;
const MAX_HEADER_SLOTS: usize = 512;

/// A parsed HTTP/1.1 request head before its body is read.
pub(crate) struct RawHead {
    pub(crate) method: String,
    pub(crate) target: String,
    pub(crate) authorization: Option<String>,
    /// Every `if-none-match` value, joined as one comma-separated list.
    #[cfg(feature = "native")]
    pub(crate) if_none_match: Option<String>,
    pub(crate) length: usize,
    /// The client keeps the connection for another request: HTTP/1.1
    /// without `connection: close` (or HTTP/1.0 with `connection: keep-alive`),
    /// and without unframed `transfer-encoding`.
    #[cfg(feature = "native")]
    pub(crate) keep_alive: bool,
}

fn read_line_bounded<R: BufRead>(
    reader: &mut R,
    line: &mut String,
    head_bytes: &mut usize,
    head_missing_message: &str,
) -> Result<(), String> {
    line.clear();
    let left = MAX_HEAD_BYTES.saturating_sub(*head_bytes).saturating_add(1);
    let read = reader
        .by_ref()
        .take(u64::try_from(left).unwrap_or(u64::MAX))
        .read_line(line)
        .map_err(|error| format!("unreadable request: {error}"))?;
    *head_bytes = head_bytes.saturating_add(read);
    if read == 0 || *head_bytes > MAX_HEAD_BYTES {
        return Err(head_missing_message.to_owned());
    }
    Ok(())
}

/// Append a bounded wire line to `head_buf`, normalizing a lone trailing `\n`
/// to `\r\n` while preserving all interior bytes verbatim for `httparse`.
fn push_wire_line(head_buf: &mut Vec<u8>, line: &str) -> bool {
    if let Some(body) = line.strip_suffix("\r\n") {
        head_buf.extend_from_slice(body.as_bytes());
        head_buf.extend_from_slice(b"\r\n");
        body.is_empty()
    } else if let Some(body) = line.strip_suffix('\n') {
        head_buf.extend_from_slice(body.as_bytes());
        head_buf.extend_from_slice(b"\r\n");
        body.is_empty()
    } else {
        head_buf.extend_from_slice(line.as_bytes());
        head_buf.extend_from_slice(b"\r\n");
        false
    }
}

struct ParsedHead {
    method: String,
    target: String,
    http_1_1: bool,
    headers: Vec<(String, String)>,
}

fn parse_with_httparse(head_buf: &[u8]) -> Result<ParsedHead, String> {
    let mut capacity = INITIAL_HEADER_SLOTS;
    loop {
        let mut storage = vec![httparse::EMPTY_HEADER; capacity];
        let mut request = httparse::Request::new(&mut storage);
        match request.parse(head_buf) {
            Ok(httparse::Status::Complete(parsed_len)) => {
                if parsed_len != head_buf.len() {
                    return Err("the request line is malformed".to_owned());
                }
                let method = request
                    .method
                    .filter(|m| !m.is_empty())
                    .ok_or_else(|| "the request line is malformed".to_owned())?
                    .to_owned();
                let target = request
                    .path
                    .filter(|p| !p.is_empty())
                    .ok_or_else(|| "the request line is malformed".to_owned())?
                    .to_owned();
                let http_1_1 = match request.version {
                    Some(1) => true,
                    Some(0) => false,
                    _ => return Err("unsupported HTTP version".to_owned()),
                };
                let mut headers = Vec::with_capacity(request.headers.len());
                for header in request.headers.iter() {
                    let value = std::str::from_utf8(header.value)
                        .map_err(|_error| "malformed header value".to_owned())?;
                    if !value
                        .bytes()
                        .all(|byte| byte == b'\t' || (byte >= 0x20 && byte != 0x7f))
                    {
                        return Err("malformed header value".to_owned());
                    }
                    headers.push((header.name.to_owned(), value.trim().to_owned()));
                }
                return Ok(ParsedHead {
                    method,
                    target,
                    http_1_1,
                    headers,
                });
            }
            Ok(httparse::Status::Partial) => {
                return Err("the request line is malformed".to_owned());
            }
            Err(httparse::Error::TooManyHeaders) if capacity < MAX_HEADER_SLOTS => {
                capacity = capacity.saturating_mul(2).min(MAX_HEADER_SLOTS);
            }
            Err(httparse::Error::Version) => {
                return Err("unsupported HTTP version".to_owned());
            }
            Err(httparse::Error::HeaderName) => {
                return Err("malformed header name".to_owned());
            }
            Err(httparse::Error::HeaderValue) => {
                return Err("malformed header value".to_owned());
            }
            Err(
                httparse::Error::Token
                | httparse::Error::NewLine
                | httparse::Error::Status
                | httparse::Error::TooManyHeaders,
            ) => {
                return Err("malformed header line".to_owned());
            }
        }
    }
}

/// Read and parse a bounded HTTP/1.1 request head, calling `before_line`
/// before each line read (for per-request deadline arming).
pub(crate) fn read_head<R: BufRead, E>(
    reader: &mut R,
    mut before_line: impl FnMut(&R) -> Result<(), E>,
    mut map_invalid: impl FnMut(String) -> E,
    head_missing_message: &str,
    reject_transfer_encoding: bool,
) -> Result<RawHead, E> {
    let mut line = String::new();
    let mut head_bytes = 0_usize;
    let mut head_buf = Vec::new();
    before_line(reader)?;
    read_line_bounded(reader, &mut line, &mut head_bytes, head_missing_message)
        .map_err(&mut map_invalid)?;
    if push_wire_line(&mut head_buf, &line) {
        return Err(map_invalid("the request line is malformed".to_owned()));
    }
    loop {
        before_line(reader)?;
        read_line_bounded(reader, &mut line, &mut head_bytes, head_missing_message)
            .map_err(&mut map_invalid)?;
        if push_wire_line(&mut head_buf, &line) {
            break;
        }
    }
    let ParsedHead {
        method,
        target,
        http_1_1,
        headers,
    } = parse_with_httparse(&head_buf).map_err(&mut map_invalid)?;
    let (mut asked_close, mut asked_keep_alive) = (false, false);
    let (mut length, mut authorization, mut transfer_encoding) = (None::<usize>, None, false);
    let mut if_none_match: Option<String> = None;
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("content-length") {
            if length.is_some() {
                return Err(map_invalid("content-length is repeated".to_owned()));
            }
            if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err(map_invalid(
                    "content-length is not a decimal length".to_owned(),
                ));
            }
            length = Some(
                value
                    .parse()
                    .map_err(|error| map_invalid(format!("content-length: {error}")))?,
            );
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            if reject_transfer_encoding {
                return Err(map_invalid("transfer-encoding is not accepted".to_owned()));
            }
            transfer_encoding = true;
        } else if name.eq_ignore_ascii_case("authorization") {
            if authorization.is_some() {
                return Err(map_invalid("authorization is repeated".to_owned()));
            }
            authorization = Some(value);
        } else if name.eq_ignore_ascii_case("if-none-match") {
            if_none_match = Some(match if_none_match {
                Some(listed) => format!("{listed}, {value}"),
                None => value,
            });
        } else if name.eq_ignore_ascii_case("connection") {
            for option in value.split(',').map(str::trim) {
                if option.eq_ignore_ascii_case("close") {
                    asked_close = true;
                } else if option.eq_ignore_ascii_case("keep-alive") {
                    asked_keep_alive = true;
                }
            }
        }
    }
    let keep_alive = !asked_close && (http_1_1 || asked_keep_alive) && !transfer_encoding;
    #[cfg(not(feature = "native"))]
    let _ = (keep_alive, if_none_match);
    Ok(RawHead {
        method,
        target,
        authorization,
        #[cfg(feature = "native")]
        if_none_match,
        length: length.unwrap_or(0),
        #[cfg(feature = "native")]
        keep_alive,
    })
}
