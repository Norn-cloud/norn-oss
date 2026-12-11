//! The preinstalled, optional governed `norn_web_fetch` tool: one allowlisted
//! page per call, decided here and fetched by a host's egress client, never
//! by the kernel.
//!
//! [`WebFetchPolicy`] fails closed: an empty or unlisted domain, a scheme
//! other than HTTPS, credentials in the URL, an IP literal and an internal
//! host name are refused before a connection opens, and the body is refused
//! once it passes the byte cap. The host's transport resolves the admitted
//! name itself and refuses any internal address (loopback, private,
//! link-local, cloud metadata) it resolves to, with no proxy or redirect, as
//! `norn-cell-rivet`'s pinned egress client does. A
//! [`WebFetchReach::LocalStub`] policy admits plain HTTP and loopback for
//! deterministic local test stubs only.
//!
//! [`receipt`] turns an admitted response into clean text with a SHA-256
//! evidence digest of the exact bytes read, stamped
//! [`IntegrityLevel::Untrusted`] under the [`UNTRUSTED_WEB_MARKING`] marking:
//! a host that keeps fetched content records it under that marking, so every
//! value read from it is untrusted and reaches governed state only through an
//! approved `Norn.endorse`.

use std::collections::BTreeMap;

use norn_ir::action::{ToolDisplay, ToolEffectHints};
use norn_ir::v2::label::{IntegrityLevel, LabelSet, UNTRUSTED_MARKING};
use norn_ir::{JsonValue, McpTool, McpToolAnnotations};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::net::internal_host;
use crate::refusal::Refusal;
use crate::uploads::sha256_hex;

/// The tool's MCP name.
pub const TOOL_NAME: &str = "norn_web_fetch";
/// The marking a host records fetched content under: reserved `untrusted`.
pub const UNTRUSTED_WEB_MARKING: &str = "untrusted.web";
/// The default response byte cap.
pub const DEFAULT_MAX_BYTES: usize = 2_097_152;
/// The largest byte cap a policy accepts.
pub const MAX_BYTES_CEILING: usize = 8_388_608;
/// The default whole-request timeout.
pub const DEFAULT_TIMEOUT_MS: u64 = 10_000;
/// The longest timeout a policy accepts.
pub const MAX_TIMEOUT_MS: u64 = 30_000;
/// The most characters of extracted text a receipt carries.
pub const MAX_TEXT_CHARS: usize = 200_000;

const TEXT_TYPES: [&str; 5] = [
    "text/html",
    "application/xhtml+xml",
    "text/plain",
    "text/markdown",
    "application/json",
];

/// Why a fetch is refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "code", rename_all = "snake_case")]
pub enum WebFetchRefusal {
    /// An allowlist entry is not a bare domain name.
    BadAllowlistEntry { entry: String },
    /// The URL does not parse or names no host.
    InvalidUrl,
    /// The URL's scheme is not admitted.
    Scheme { scheme: String },
    /// The URL carries a user name or password.
    Credentials,
    /// The URL's host is an IP literal.
    IpLiteral,
    /// The URL's host names the cell's own machine or network.
    InternalHost { host: String },
    /// The host is not on the policy's allowlist.
    NotAllowlisted { host: String },
    /// The response is larger than the byte cap.
    TooLarge { max_bytes: usize },
    /// The response is not a text document.
    UnsupportedContent { content_type: String },
    /// The response status is not a success.
    Status { status: u16 },
    /// The request failed or timed out, or the name resolved to no public
    /// address.
    Transport,
}

/// Which network a policy may reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebFetchReach {
    /// HTTPS to public addresses only.
    Public,
    /// Plain HTTP and loopback too: deterministic local test stubs only.
    LocalStub,
}

/// The allowlist, reach and caps one fetch runs under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebFetchPolicy {
    domains: Vec<String>,
    reach: WebFetchReach,
    max_bytes: usize,
    timeout_ms: u64,
}

impl WebFetchPolicy {
    /// A public, HTTPS-only policy over `domains` with the default caps. An
    /// entry is a domain name, matched exactly, or `*.` and a domain, matched
    /// by its subdomains.
    ///
    /// # Errors
    ///
    /// [`WebFetchRefusal::BadAllowlistEntry`] for an entry that is neither.
    pub fn new<I, S>(domains: I) -> Result<Self, WebFetchRefusal>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let domains = domains
            .into_iter()
            .map(|entry| {
                let entry = entry.as_ref().trim().trim_end_matches('.');
                let name = entry.strip_prefix("*.").unwrap_or(entry);
                let valid = !name.is_empty()
                    && !name.starts_with(['.', '-'])
                    && name
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'));
                if valid {
                    Ok(entry.to_ascii_lowercase())
                } else {
                    Err(WebFetchRefusal::BadAllowlistEntry {
                        entry: entry.to_owned(),
                    })
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            domains,
            reach: WebFetchReach::Public,
            max_bytes: DEFAULT_MAX_BYTES,
            timeout_ms: DEFAULT_TIMEOUT_MS,
        })
    }

    /// This policy with `reach`.
    #[must_use]
    pub const fn with_reach(mut self, reach: WebFetchReach) -> Self {
        self.reach = reach;
        self
    }

    /// This policy with caps clamped to [`MAX_BYTES_CEILING`] and
    /// [`MAX_TIMEOUT_MS`].
    #[must_use]
    pub fn with_caps(mut self, max_bytes: usize, timeout_ms: u64) -> Self {
        self.max_bytes = max_bytes.min(MAX_BYTES_CEILING);
        self.timeout_ms = timeout_ms.min(MAX_TIMEOUT_MS);
        self
    }

    /// The response byte cap.
    #[must_use]
    pub const fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    /// The whole-request timeout.
    #[must_use]
    pub const fn timeout_ms(&self) -> u64 {
        self.timeout_ms
    }

    /// The reach this policy admits.
    #[must_use]
    pub const fn reach(&self) -> WebFetchReach {
        self.reach
    }

    /// The URL `raw`, once its scheme, credentials and host are admitted.
    ///
    /// # Errors
    ///
    /// The first [`WebFetchRefusal`] that applies.
    pub fn admit(&self, raw: &str) -> Result<url::Url, WebFetchRefusal> {
        let url = url::Url::parse(raw).map_err(|_error| WebFetchRefusal::InvalidUrl)?;
        let stub = self.reach == WebFetchReach::LocalStub;
        if url.scheme() != "https" && !(stub && url.scheme() == "http") {
            return Err(WebFetchRefusal::Scheme {
                scheme: url.scheme().to_owned(),
            });
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(WebFetchRefusal::Credentials);
        }
        let host = url.host().ok_or(WebFetchRefusal::InvalidUrl)?;
        let url::Host::Domain(domain) = host else {
            return Err(WebFetchRefusal::IpLiteral);
        };
        let domain = domain.trim_end_matches('.').to_ascii_lowercase();
        if !stub && internal_host(&host) {
            return Err(WebFetchRefusal::InternalHost { host: domain });
        }
        let listed = self
            .domains
            .iter()
            .any(|entry| match entry.strip_prefix("*.") {
                Some(parent) => domain
                    .strip_suffix(parent)
                    .is_some_and(|head| head.len() > 1 && head.ends_with('.')),
                None => *entry == domain,
            });
        if listed {
            Ok(url)
        } else {
            Err(WebFetchRefusal::NotAllowlisted { host: domain })
        }
    }
}

/// The evidence of one admitted fetch: the page as clean text, the SHA-256
/// of the exact bytes read, and the untrusted label every value from it
/// carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebFetchReceipt {
    pub url: String,
    pub fetched_at_ms: u64,
    pub status: u16,
    pub content_type: String,
    pub bytes: usize,
    pub sha256: String,
    pub marking: &'static str,
    pub label: LabelSet,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub text: String,
    pub truncated: bool,
}

/// The receipt of `body`, read from `url` with `status` and `content_type`
/// at `fetched_at_ms`.
///
/// # Errors
///
/// [`WebFetchRefusal::Status`] for a non-success status,
/// [`WebFetchRefusal::UnsupportedContent`] for a body that is not text, and
/// [`WebFetchRefusal::TooLarge`] for one over `policy`'s cap.
pub fn receipt(
    policy: &WebFetchPolicy,
    url: &url::Url,
    (status, content_type): (u16, &str),
    body: &[u8],
    fetched_at_ms: u64,
) -> Result<WebFetchReceipt, WebFetchRefusal> {
    if !(200..300).contains(&status) {
        return Err(WebFetchRefusal::Status { status });
    }
    let media = content_type
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if !TEXT_TYPES.contains(&media.as_str()) {
        return Err(WebFetchRefusal::UnsupportedContent {
            content_type: media,
        });
    }
    if body.len() > policy.max_bytes {
        return Err(WebFetchRefusal::TooLarge {
            max_bytes: policy.max_bytes,
        });
    }
    let page = String::from_utf8_lossy(body);
    let html = media.contains("html");
    let extracted = if html {
        html_to_text(&page)
    } else {
        tidy(&page)
    };
    let text: String = extracted.chars().take(MAX_TEXT_CHARS).collect();
    Ok(WebFetchReceipt {
        url: url.as_str().to_owned(),
        fetched_at_ms,
        status,
        content_type: media,
        bytes: body.len(),
        sha256: sha256_hex(body),
        marking: UNTRUSTED_WEB_MARKING,
        label: LabelSet {
            integrity: IntegrityLevel::Untrusted,
            ..LabelSet::default()
        },
        title: html.then(|| title(&page)).flatten(),
        truncated: text.len() < extracted.len(),
        text,
    })
}

/// The tool's MCP definition: read-only, open-world, one `url` argument.
#[must_use]
pub fn tool() -> McpTool {
    let text = |value: &str| JsonValue::String(value.to_owned());
    let object = |pairs: Vec<(&str, JsonValue)>| -> BTreeMap<String, JsonValue> {
        pairs
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect()
    };
    let url = object(vec![
        ("type", text("string")),
        ("format", text("uri")),
        (
            "description",
            text("An https URL on an allowlisted domain."),
        ),
    ]);
    McpTool {
        name: TOOL_NAME.to_owned(),
        display: ToolDisplay {
            title: Some("Fetch one web page".to_owned()),
            description: Some("Fetch one page from an allowlisted HTTPS domain as clean text with a SHA-256 evidence digest. The content is untrusted: it carries the untrusted.web marking and reaches governed state only through an approved Norn.endorse.".to_owned()),
        },
        input_schema: object(vec![
            ("type", text("object")),
            ("additionalProperties", JsonValue::Bool(false)),
            ("required", JsonValue::Array(vec![text("url")])),
            ("properties", JsonValue::Object(object(vec![("url", JsonValue::Object(url))]))),
        ]),
        output_schema: None,
        annotations: Some(McpToolAnnotations {
            title: None,
            effects: ToolEffectHints {
                read_only_hint: Some(true),
                destructive_hint: Some(false),
                idempotent_hint: Some(true),
            },
            open_world_hint: Some(true),
        }),
        meta: Some(object(vec![
            ("norn/optional", JsonValue::Bool(true)),
            ("norn/integrity", text("untrusted")),
            ("norn/marking", text(UNTRUSTED_WEB_MARKING)),
        ])),
    }
}

/// Each cell's domain allowlist, as a host is configured: a JSON object from
/// `orgId/environmentId` to domain entries ([`WebFetchPolicy::new`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct WebFetchDomains(BTreeMap<String, Vec<String>>);

impl WebFetchDomains {
    /// The allowlists of `raw`.
    ///
    /// # Errors
    ///
    /// `raw` is not a JSON object of domain lists.
    pub fn parse(raw: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(raw)
    }

    /// The policy the cell keyed `cell` ([`crate::scope::CellScope::key`]) offers a caller
    /// who may reveal `markings`: none unless the cell lists valid domains
    /// and the caller may reveal [`UNTRUSTED_WEB_MARKING`] or its parent, the
    /// reserved `untrusted` marking, so only who may read what it returns is
    /// offered the tool.
    #[must_use]
    pub fn offered(&self, cell: &str, markings: &[String]) -> Option<WebFetchPolicy> {
        let domains = self.0.get(cell).filter(|domains| !domains.is_empty())?;
        let reads = |marking: &String| {
            [UNTRUSTED_WEB_MARKING, UNTRUSTED_MARKING].contains(&marking.as_str())
        };
        if markings.iter().any(reads) {
            WebFetchPolicy::new(domains).ok()
        } else {
            None
        }
    }
}

/// What one MCP message asks of the tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpWebFetch {
    /// `tools/list`: the catalog the tool may join.
    List,
    /// `tools/call` of [`TOOL_NAME`]: the request id, and the URL when the
    /// arguments are exactly `{url}` with a string.
    Call { id: Value, url: Option<String> },
}

impl McpWebFetch {
    /// Read one MCP POST body: `None` for a notification, a malformed
    /// message and every other method or tool, which the cell's own MCP
    /// session answers.
    #[must_use]
    pub fn read(body: &str) -> Option<Self> {
        let message: Value = serde_json::from_str(body).ok()?;
        let id = message
            .get("id")
            .filter(|id| id.is_string() || id.is_number())?;
        if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return None;
        }
        let params = message.get("params");
        match message.get("method").and_then(Value::as_str)? {
            "tools/list" => Some(Self::List),
            "tools/call" if params?.get("name")?.as_str()? == TOOL_NAME => {
                let arguments = params?.get("arguments").and_then(Value::as_object);
                let url = arguments.filter(|fields| fields.len() == 1);
                let url = url.and_then(|fields| fields.get("url")?.as_str());
                Some(Self::Call {
                    id: id.clone(),
                    url: url.map(str::to_owned),
                })
            }
            _ => None,
        }
    }
}

/// The `tools/list` reply `body` with [`tool`] on its last page; `None` when
/// `body` is not a catalog page.
#[must_use]
pub fn advertise(body: &str) -> Option<String> {
    let mut reply: Value = serde_json::from_str(body).ok()?;
    let page = reply.get_mut("result")?;
    if page.get("nextCursor").is_some() {
        return Some(body.to_owned());
    }
    let tools = page.get_mut("tools")?.as_array_mut()?;
    tools.push(serde_json::to_value(tool()).ok()?);
    Some(reply.to_string())
}

/// The JSON-RPC answer to request `id`: `fetched`, the receipt or the
/// refusal, as a tool result (the receipt carries its SHA-256 digest and
/// untrusted label), or the unknown-tool error when the tool is not offered.
#[must_use]
pub fn tool_result(
    id: &Value,
    fetched: Option<&Result<WebFetchReceipt, WebFetchRefusal>>,
) -> Value {
    let Some(fetched) = fetched else {
        let refusal =
            Refusal::invalid("unknown tool; discover this connection's tools/list catalog");
        let error = json!({"code": -32602, "message": refusal.message, "data": refusal});
        return json!({"jsonrpc": "2.0", "id": id, "error": error});
    };
    let value = match fetched {
        Ok(page) => serde_json::to_value(page),
        Err(refusal) => serde_json::to_value(refusal),
    };
    let value = value.unwrap_or(Value::Null);
    let content = json!([{"type": "text", "text": value.to_string()}]);
    let result =
        json!({"content": content, "structuredContent": value, "isError": fetched.is_err()});
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// The `<title>` of `html`, as clean text.
fn title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let open = lower.get(start..)?.find('>')?;
    let body_start = start.checked_add(open)?.checked_add(1)?;
    let close = lower.get(body_start..)?.find("</title")?;
    let inner = html.get(body_start..body_start.checked_add(close)?)?;
    let text = tidy(&decode_entities(inner));
    (!text.is_empty()).then_some(text)
}

/// `html` as plain text: scripts, styles and the head dropped, block
/// elements on their own lines, list items as `- ` and headings as `#`
/// markdown, entities decoded and whitespace collapsed.
#[must_use]
pub fn html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len().min(MAX_TEXT_CHARS));
    let mut rest = html;
    while let Some((text, tail)) = rest.split_once('<') {
        out.push_str(&decode_entities(text));
        rest = tag(&mut out, tail);
    }
    out.push_str(&decode_entities(rest));
    tidy(&out)
}

/// Consume the tag `tail` starts with (after its `<`), writing its line
/// structure to `out`; the rest of the document.
fn tag<'h>(out: &mut String, tail: &'h str) -> &'h str {
    if let Some(comment) = tail.strip_prefix("!--") {
        return comment.split_once("-->").map_or("", |(_, after)| after);
    }
    let Some((inside, after)) = tail.split_once('>') else {
        return "";
    };
    let closing = inside.starts_with('/');
    let name = inside
        .trim_start_matches('/')
        .split(|c: char| c.is_ascii_whitespace() || c == '/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let skipped = matches!(
        name.as_str(),
        "script" | "style" | "noscript" | "template" | "svg" | "head" | "iframe"
    );
    if !closing && skipped && !inside.ends_with('/') {
        return skip_element(after, &name);
    }
    let heading = name
        .strip_prefix('h')
        .and_then(|level| level.parse::<usize>().ok())
        .filter(|&level| matches!(level, 1..=6));
    match heading {
        Some(level) if !closing => {
            out.push_str("\n\n");
            out.push_str(&"#".repeat(level));
            out.push(' ');
        }
        Some(_) => out.push_str("\n\n"),
        None if name == "li" && !closing => out.push_str("\n- "),
        None if name == "p" => out.push_str("\n\n"),
        None if block(&name) => out.push('\n'),
        None if name == "td" || name == "th" => out.push(' '),
        None => {}
    }
    after
}

/// Whether `name` is a block element that starts a new line.
fn block(name: &str) -> bool {
    matches!(
        name,
        "div"
            | "br"
            | "tr"
            | "ul"
            | "ol"
            | "table"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "main"
            | "nav"
            | "aside"
            | "blockquote"
            | "pre"
            | "hr"
            | "dl"
            | "dt"
            | "dd"
    )
}

/// The document after the closing tag of the `name` element `rest` is inside.
fn skip_element<'h>(rest: &'h str, name: &str) -> &'h str {
    let mut tail = rest;
    while let Some((_, after)) = tail.split_once("</") {
        let closes = after
            .get(..name.len())
            .is_some_and(|candidate| candidate.eq_ignore_ascii_case(name));
        if closes {
            return after.split_once('>').map_or("", |(_, rest)| rest);
        }
        tail = after;
    }
    ""
}

/// `text` with its character and numeric entities decoded.
fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('&') {
        out.push_str(before);
        let decoded = after
            .split_once(';')
            .filter(|(name, _)| name.len() <= 10)
            .and_then(|(name, tail)| entity(name).map(|ch| (ch, tail)));
        if let Some((ch, tail)) = decoded {
            out.push(ch);
            rest = tail;
        } else {
            out.push('&');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn entity(name: &str) -> Option<char> {
    let code = match name.strip_prefix('#') {
        Some(hex) if hex.starts_with(['x', 'X']) => u32::from_str_radix(hex.get(1..)?, 16).ok(),
        Some(decimal) => decimal.parse::<u32>().ok(),
        None => None,
    };
    if let Some(code) = code {
        return char::from_u32(code);
    }
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        "mdash" => Some('\u{2014}'),
        "ndash" => Some('\u{2013}'),
        "hellip" => Some('\u{2026}'),
        "copy" => Some('\u{a9}'),
        _ => None,
    }
}

/// `text` with whitespace runs collapsed within each line, lines trimmed and
/// blank-line runs collapsed to one.
fn tidy(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut gap = false;
    for line in text.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        if words.is_empty() {
            gap = !out.is_empty();
            continue;
        }
        if !out.is_empty() {
            out.push_str(if gap { "\n\n" } else { "\n" });
        }
        out.push_str(&words.join(" "));
        gap = false;
    }
    out
}

#[cfg(test)]
mod tests {
    use norn_ir::v2::label::IntegrityLevel::Untrusted;

    use super::{McpWebFetch as M, TOOL_NAME, WebFetchDomains as D, advertise, tool_result};
    use super::{WebFetchPolicy, html_to_text, receipt};
    use serde_json::{Value, json};

    #[test]
    fn the_policy_fails_closed_and_pages_become_untrusted_text() {
        let policy = WebFetchPolicy::new(["docs.example.com", "*.example.org"]).expect("policy");
        let refused = |url: &str| policy.admit(url).err().map(|e| format!("{e:?}"));
        for (url, want) in [
            ("https://docs.example.com/a", ""),
            ("https://a.b.example.org/", ""),
            ("https://example.org/", "NotAllowlisted"),
            ("https://docs.example.com.evil.com/", "NotAllowlisted"),
            ("http://docs.example.com/", "Scheme"),
            ("file:///etc/passwd", "Scheme"),
            ("https://u:p@docs.example.com/", "Credentials"),
            ("https://169.254.169.254/latest", "IpLiteral"),
            ("https://[fd00::1]/", "IpLiteral"),
            ("https://localhost/", "InternalHost"),
            ("https://metadata/", "InternalHost"),
        ] {
            let got = refused(url).unwrap_or_default();
            assert_eq!(got.split(' ').next(), Some(want), "{url}");
        }
        let none = WebFetchPolicy::new([""; 0]).expect("empty");
        assert!(none.admit("https://x.org/").is_err() && WebFetchPolicy::new(["x/"]).is_err());
        let url = policy.admit("https://docs.example.com/a").expect("url");
        let page = b"<head><title>A &amp; B</title></head><script>x()</script><h1>T</h1><p>a&nbsp;<b>5</b></p><ul><li>x</li><li>y</li></ul><!-- z -->";
        let got = receipt(&policy, &url, (200, "text/html; charset=utf-8"), page, 7).expect("ok");
        assert_eq!(got.text, "# T\n\na 5\n\n- x\n- y");
        assert_eq!(got.sha256, crate::uploads::sha256_hex(page));
        assert_eq!(
            (got.title.as_deref(), got.label.integrity),
            (Some("A & B"), Untrusted)
        );
        let text = html_to_text("&lt;b&gt; &#65;&#x42; &bogus; <br/>c");
        assert_eq!(text, "<b> AB &bogus;\nc");
        let cells = D::parse(r#"{"o/a": ["docs.example.com"], "o/b": []}"#).expect("cells");
        let offered = |cell, marking: &str| cells.offered(cell, &[marking.into()]).is_some();
        assert!(offered("o/a", "untrusted.web") && offered("o/a", "untrusted"));
        assert!(!offered("o/a", "untrusted.x") && !offered("o/b", "untrusted"));
        assert!(!offered("o/z", "untrusted") && !offered("o/a", "pii"));
        let msg = |args: Value| {
            json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": TOOL_NAME, "arguments": args}}).to_string()
        };
        let call = |url| Some(M::Call { id: json!(1), url });
        for (body, want) in [
            (msg(json!({"url": "u"})), call(Some("u".into()))),
            (msg(json!({"url": "u", "x": 1})), call(None)),
            (msg(json!({})).replace("\"id\":1,", ""), None),
            (msg(json!({})).replace("call", "list"), Some(M::List)),
            (msg(json!({})).replace(TOOL_NAME, "x"), None),
        ] {
            assert_eq!(M::read(&body), want, "{body}");
        }
        let listed = |page: Value| advertise(&json!({"result": page}).to_string()).expect("page");
        assert!(listed(json!({"tools": []})).contains(TOOL_NAME));
        assert!(!listed(json!({"nextCursor": "d"})).contains(TOOL_NAME));
        let unknown = tool_result(&json!(1), None).to_string();
        let fetched = tool_result(&json!(1), Some(&Ok(got))).to_string();
        assert!(unknown.contains("-32602") && fetched.contains("\"untrusted\""));
    }
}
