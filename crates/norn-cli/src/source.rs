//! `norn source pull`: read one source and print sealed raw observations.
//! `norn source schema`: read a pack's pinned schema originals.
//!
//! `SRC-READ-1`: a pull only sends GET requests to its declared `ERPNext` connector.
//! `SRC-IDENT-1`: canonical references come only from the reviewed crosswalk.
//! SKUs, labels and arrival order never establish identity, and a row outside
//! the crosswalk carries no reference, so mapping holds it back as a finding.
//! `SRC-LIVE-1`: a refused read fails the pull. There is no recorded fallback.
mod introspect;
mod introspect_command;
mod schema_command;

use super::cell::{Endpoint, encode, read_bounded_response, read_regular_file_bounded};
use clap::{Args, Subcommand};
use norn_ir::connector::{ConnectorKeysetProfile, ConnectorResource, ConnectorRoot};
use norn_ir::{RuntimeObject, RuntimeValue};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

const MAX_PAGES: usize = 1000;
const MAX_PAGE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_TOTAL_ROWS: usize = 100_000;
const MAX_CONNECTOR_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Debug, Args)]
pub(super) struct SourceArgs {
    #[command(subcommand)]
    command: SourceCommand,
}

#[derive(Debug, Subcommand)]
enum SourceCommand {
    /// Draft an authoring pack from an existing file or delimited-file directory.
    Introspect(introspect_command::IntrospectCli),
    /// Read a pack's pinned schema originals and print the source schema with its loss report.
    Schema(schema_command::SchemaArgs),
    /// Read a source and print one sealed raw observation per line.
    Pull {
        /// Environment variable holding the reviewed identity crosswalk JSON.
        #[arg(long)]
        crosswalk_env: String,
        /// Frappe connector artifact declaring the `ERPNext` resources.
        #[arg(long)]
        connector: PathBuf,
        /// Capture time in epoch milliseconds, supplied by the caller's clock.
        #[arg(long)]
        extracted_at_ms: u64,
    },
}

/// Reviewed native document IDs and their canonical references.
type Crosswalk = BTreeMap<String, String>;

fn crosswalk(text: &str) -> Result<Crosswalk, String> {
    let document = RuntimeValue::from_json_text(text).map_err(|e| e.to_string())?;
    let Some(RuntimeValue::Object(items)) = document.pointer("/erpnext/items") else {
        return Err("crosswalk lacks erpnext.items".into());
    };
    items
        .iter()
        .map(|(id, value)| {
            let target = value
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or("crosswalk targets must be nonblank text")?;
            Ok((id.clone(), target.to_owned()))
        })
        .collect()
}

/// One source record, shaped by its adapter into a declared dataset row.
#[derive(Debug, PartialEq, Eq)]
struct SourceRow {
    id: String,
    version: String,
    record: RuntimeObject,
}

fn text<'a>(value: &'a RuntimeValue, pointer: &str) -> Result<&'a str, String> {
    value
        .pointer(pointer)
        .and_then(RuntimeValue::as_str)
        .ok_or_else(|| format!("source response lacks text at {pointer}"))
}

fn array<'a>(value: &'a RuntimeValue, pointer: &str) -> Result<&'a [RuntimeValue], String> {
    match value.pointer(pointer) {
        Some(RuntimeValue::Array(items)) => Ok(items),
        _ => Err(format!("source response lacks an array at {pointer}")),
    }
}

fn string(value: &str) -> RuntimeValue {
    RuntimeValue::String(value.to_owned())
}

/// Shape one declared `ERPNext` Item row.
fn erpnext_row(row: &RuntimeValue, crosswalk: &Crosswalk) -> Result<SourceRow, String> {
    let name = text(row, "/name")?;
    let code = text(row, "/item_code")?;
    let item = crosswalk.get(name);
    let mut record = RuntimeObject::from([
        ("name".to_owned(), string(name)),
        ("uom".to_owned(), string(text(row, "/stock_uom")?)),
    ]);
    record.insert("code".into(), string(code));
    record.insert("label".into(), string(text(row, "/item_name")?));
    if let Some(item) = item {
        record.insert("norn_ref".into(), string(item));
    }
    Ok(SourceRow {
        id: name.to_owned(),
        version: text(row, "/modified")?.to_owned(),
        record,
    })
}

/// Seal a row as `norn.raw_observation/v1`; the cell rechecks every member.
fn observation(pipeline: &str, row: SourceRow, extracted_at: u64) -> Result<String, String> {
    let payload = RuntimeValue::Object(row.record);
    let digest = norn_ir::canonical::HashProfile::Norn1
        .hash_json(serde_json::to_string(&payload).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let raw = norn_ir::runtime_object! {
        "contract" => "norn.raw_observation/v1",
        "source" => "erpnext",
        "source_id" => row.id,
        "event_id" => row.version.clone(),
        "source_version" => row.version,
        "pipeline_version" => pipeline,
        "kind" => "upsert",
        "extracted_at" => extracted_at,
        "payload" => payload,
        "payload_digest" => digest,
    };
    let line = norn_ir::runtime_object! {"dataset" => "Item", "raw" => raw};
    serde_json::to_string(&line).map_err(|e| e.to_string())
}

/// The agent for `base`: a loopback source is reached directly, never through
/// an environment proxy. A base that does not parse gets no proxy either;
/// `checked_url` refuses it before any request.
fn agent(base: &str) -> ureq::Agent {
    let builder = ureq::Agent::config_builder();
    let builder = match Endpoint::parse(base) {
        Ok(endpoint) => endpoint.configure(builder),
        Err(_refused) => builder.proxy(None),
    };
    builder
        .http_status_as_error(false)
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(60)))
        .build()
        .into()
}

fn object_text<'a>(value: &'a RuntimeValue, field: &str) -> Result<&'a str, String> {
    value
        .as_object()
        .and_then(|object| object.get(field))
        .and_then(RuntimeValue::as_str)
        .ok_or_else(|| format!("source response lacks text field {field}"))
}

/// Read a body, refusing any status but 200 without disclosing source error bodies.
fn accepted(
    response: Result<ureq::http::Response<ureq::Body>, ureq::Error>,
) -> Result<RuntimeValue, String> {
    let mut response = response.map_err(|_error| "source request failed".to_owned())?;
    let status = response.status();
    if status != 200 {
        return Err(format!("source refused the read: HTTP {status}"));
    }
    let body = read_bounded_response(
        response.body_mut().as_reader(),
        MAX_PAGE_BYTES,
        "source response",
    )?;
    RuntimeValue::from_json_text(&body).map_err(|e| e.to_string())
}

fn validate_doctype_segment(doctype: &str) -> Result<String, String> {
    if doctype.is_empty()
        || doctype == "."
        || doctype == ".."
        || doctype
            .chars()
            .any(|ch| ch.is_control() || matches!(ch, '/' | '\\' | '?' | '#' | '%'))
    {
        return Err("connector doctype must be a single safe path segment".into());
    }
    Ok(encode(doctype))
}

fn keyset_read<'a>(
    connector: &'a ConnectorRoot,
    resource: &str,
) -> Result<(String, &'a ConnectorKeysetProfile, String), String> {
    let (endpoint, doctype, keyset, items_path) = connector
        .resources
        .iter()
        .find_map(|candidate| {
            let ConnectorResource::Delta {
                resource_id,
                endpoint,
                items_path,
                keyset: Some(keyset),
                additional,
                ..
            } = candidate
            else {
                return None;
            };
            if resource_id != resource {
                return None;
            }
            let doctype = additional.get("doctype")?.as_string()?;
            Some((
                endpoint.as_str(),
                doctype,
                keyset.as_ref(),
                items_path.clone(),
            ))
        })
        .ok_or_else(|| format!("connector declares no keyset resource {resource}"))?;
    let encoded_doctype = validate_doctype_segment(doctype)?;
    Ok((
        endpoint.replace("{doctype}", &encoded_doctype),
        keyset,
        items_path,
    ))
}

fn pull_frappe(
    agent: &ureq::Agent,
    base: &str,
    authorization: &str,
    connector: &ConnectorRoot,
    crosswalk: &Crosswalk,
) -> Result<Vec<SourceRow>, String> {
    let mut rows = Vec::new();
    let (path, keyset, items_path) = keyset_read(connector, "item_catalog")?;
    let url = checked_url(base, &path)?;
    let fields = serde_json::to_string(&keyset.fields).map_err(|e| e.to_string())?;
    let order = format!(
        "{} asc, {} asc",
        keyset.watermark_field, keyset.tie_breaker_field
    );
    let size = keyset.page_size.to_string();
    let page_size = usize::try_from(keyset.page_size).map_err(|e| e.to_string())?;
    if page_size == 0 {
        return Err("source page size must be positive".into());
    }
    let mut cursor: Option<(String, String)> = None;
    let mut seen_cursors: BTreeSet<(String, String)> = BTreeSet::new();
    for _ in 0..MAX_PAGES {
        let mut request = agent
            .get(&url)
            .query(&keyset.fields_param, &fields)
            .query(&keyset.order_param, &order)
            .query(&keyset.page_param, "0")
            .query(&keyset.size_param, &size);
        if let Some((modified, name)) = &cursor {
            let filters = serde_json::json!([[keyset.watermark_field, ">=", modified]]);
            let alternatives = serde_json::json!([
                [keyset.watermark_field, ">", modified],
                [keyset.tie_breaker_field, ">", name]
            ]);
            request = request
                .query(&keyset.filters_param, filters.to_string())
                .query(&keyset.or_filter_param, alternatives.to_string());
        }
        let page = accepted(request.header("authorization", authorization).call())?;
        let items = array(&page, &items_path)?;
        let Some(last) = items.last() else {
            return Ok(rows);
        };
        let next = (
            object_text(last, &keyset.watermark_field)?.to_owned(),
            object_text(last, &keyset.tie_breaker_field)?.to_owned(),
        );
        if cursor.as_ref().is_some_and(|old| next.0 < old.0) || !seen_cursors.insert(next.clone()) {
            return Err("source keyset cursor did not advance".into());
        }
        cursor = Some(next);
        for item in items {
            if rows.len() >= MAX_TOTAL_ROWS {
                return Err("source exceeded the total row bound".into());
            }
            rows.push(erpnext_row(item, crosswalk)?);
        }
        if items.len() < page_size {
            return Ok(rows);
        }
    }
    Err("source exceeded the page bound".into())
}

fn env(name: &str) -> Result<String, String> {
    std::env::var(name).map_err(|_e| format!("{name} is unavailable"))
}

/// Credentials travel only over TLS, except to this machine.
fn checked_url(base: &str, path: &str) -> Result<String, String> {
    if !path.starts_with('/') {
        return Err("connector endpoint must be a path beginning with '/'".into());
    }
    let url = format!("{}{path}", base.trim_end_matches('/'));
    let endpoint = Endpoint::parse(&url).map_err(|e| format!("source {e}"))?;
    if endpoint.has_query() {
        return Err("source URL must not contain a query".into());
    }
    if endpoint.is_https() || endpoint.is_loopback_http() {
        return Ok(url);
    }
    Err("source URL must be HTTPS or loopback".into())
}

fn read_connector(path: &Path) -> Result<ConnectorRoot, String> {
    let text = read_regular_file_bounded(path, MAX_CONNECTOR_BYTES, "8 MiB connector limit")?;
    let artifact: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let payload = artifact.get("payload").ok_or("connector has no payload")?;
    serde_json::from_value(payload.clone()).map_err(|e| e.to_string())
}

pub(super) fn execute(args: &SourceArgs) -> Result<(String, bool), String> {
    match &args.command {
        SourceCommand::Introspect(args) => introspect_command::execute_cli(args),
        SourceCommand::Schema(args) => schema_command::execute(args),
        SourceCommand::Pull {
            crosswalk_env,
            connector,
            extracted_at_ms,
        } => execute_pull(crosswalk_env, connector, *extracted_at_ms),
    }
}

fn execute_pull(
    crosswalk_env: &str,
    connector: &Path,
    extracted_at_ms: u64,
) -> Result<(String, bool), String> {
    let crosswalk_text = env(crosswalk_env)?;
    let crosswalk = crosswalk(&crosswalk_text)?;
    let connector = read_connector(connector)?;
    let base = env("ERPNEXT_BASE_URL")?;
    let agent = agent(&base);
    let authorization = format!(
        "token {}:{}",
        env("ERPNEXT_API_KEY")?,
        env("ERPNEXT_API_SECRET")?
    );
    let rows = pull_frappe(&agent, &base, &authorization, &connector, &crosswalk)?;
    let digest = norn_ir::canonical::HashProfile::Norn1
        .hash_json(serde_json::to_string(&crosswalk_text).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    let pipeline = format!("norn-source/1+crosswalk.{digest}");
    let lines = rows
        .into_iter()
        .map(|row| observation(&pipeline, row, extracted_at_ms))
        .collect::<Result<Vec<_>, _>>()?;
    Ok((lines.join("\n"), true))
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "synthetic adapter scenarios")]
mod tests {
    use super::*;
    use norn_testkit::hegel::generators as gs;

    #[test]
    fn src_ident_1_only_reviewed_items_carry_canonical_identity() {
        crate::test_support::assert_hegel(16, |tc| {
            let row_id = tc.draw(gs::from_regex("ROW-[0-9]{1,6}").fullmatch(true));
            let item_code = tc.draw(gs::from_regex("ITEM-[A-Z0-9]{1,8}").fullmatch(true));
            let norn_ref = tc.draw(gs::from_regex("[a-z]{2,6}/item/[0-9]{1,8}").fullmatch(true));
            let seq = tc.draw(gs::integers::<u64>().min_value(1).max_value(1000));
            let reviewed = tc.draw(gs::booleans());
            let raw = serde_json::json!({"name":row_id,"item_code":item_code,"item_name":"Sample","stock_uom":"Nos","modified":"2026-11-04 00:00:00"}).to_string();
            let row = RuntimeValue::from_json_text(raw).expect("row");
            let xw = if reviewed {
                crosswalk(&serde_json::json!({"erpnext":{"items":{&row_id:&norn_ref}}}).to_string())
                    .expect("reviewed")
            } else {
                Crosswalk::default()
            };
            let mapped = erpnext_row(&row, &xw).expect("mapped");
            let want = reviewed.then(|| string(&norn_ref));
            assert_eq!(mapped.record.get("norn_ref"), want.as_ref());
            let sealed =
                RuntimeValue::from_json_text(observation("test/1", mapped, seq).expect("sealed"))
                    .expect("JSON");
            assert_eq!(text(&sealed, "/raw/source"), Ok("erpnext"));
            assert!(text(&sealed, "/raw/payload_digest").is_ok());
            Ok(())
        });
    }

    #[test]
    fn oracle_src_read_1_keyset_keeps_the_boundary_item_when_an_earlier_item_moves() {
        crate::test_support::assert_hegel(6, |tc| {
            use std::io::{BufRead as _, BufReader, Write as _};
            let first = tc.draw(gs::from_regex("row-[a-z]{1,6}"));
            let second = tc.draw(gs::from_regex("ROW-[A-Z]{1,6}"));
            let (moved, boundary) = (first.clone(), second.clone());
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listen");
            let base = format!("http://{}", listener.local_addr().expect("address"));
            let server = std::thread::spawn(move || {
                let row = |name: &str, modified: &str| serde_json::json!({"name":name,"item_code":name,"item_name":name,"stock_uom":"Nos","modified":modified});
                let mut requests = Vec::new();
                for step in 0..4 {
                    let (mut socket, _) = listener.accept().expect("request");
                    socket
                        .set_read_timeout(Some(Duration::from_secs(2)))
                        .expect("timeout");
                    let mut reader = BufReader::new(socket.try_clone().expect("socket"));
                    let mut request = String::new();
                    loop {
                        let mut line = String::new();
                        reader.read_line(&mut line).expect("header");
                        if line.is_empty() || line == "\r\n" {
                            break;
                        }
                        request.push_str(&line);
                    }
                    let keyset = request.contains("or_filters=");
                    let data = match (step, keyset) {
                        (0, _) => vec![row(&moved, "2026-11-04 00:00:00")],
                        (1, true) => vec![row(&boundary, "2026-11-04 00:00:00")],
                        (1, false) | (2, true) => vec![row(&moved, "2026-11-04 00:00:01")],
                        _ => Vec::new(),
                    };
                    let done = data.is_empty();
                    let body = serde_json::json!({"data":data}).to_string();
                    let len = body.len();
                    let head =
                        format!("HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nConnection: close");
                    write!(socket, "{head}\r\n\r\n{body}").expect("response");
                    requests.push(request);
                    if done {
                        break;
                    }
                }
                requests
            });
            let fixture = "fixtures/connectors/frappe.connector.json";
            let fixture = crate::test_support::repo_root().join(fixture);
            let mut connector = read_connector(&fixture).expect("connector");
            for resource in &mut connector.resources {
                if let ConnectorResource::Delta {
                    resource_id,
                    keyset: Some(keyset),
                    ..
                } = resource
                    && resource_id == "item_catalog"
                {
                    keyset.page_size = 1;
                }
            }
            let (http, token, none) = (agent(&base), "token fixture:fixture", Crosswalk::default());
            let rows = pull_frappe(&http, &base, token, &connector, &none).expect("sweep");
            let ids: Vec<_> = rows.iter().map(|row| row.id.as_str()).collect();
            assert_eq!(ids, [first.as_str(), second.as_str(), first.as_str()]);
            let requests = server.join().expect("server");
            let fresh = requests.iter().all(|r| r.contains("limit_start=0"));
            assert!(requests.len() == 4 && fresh, "{requests:?}");
            let page = requests.get(1).expect("second page");
            let keyed = page.contains("filters=") && page.contains("or_filters=");
            assert!(keyed && page.contains(first.as_str()), "{page}");
            Ok(())
        });
    }

    #[test]
    fn src_read_1_credentials_require_tls_or_loopback_and_doctypes_stay_safe() {
        crate::test_support::assert_hegel(32, |tc| {
            let scheme = tc.draw(gs::from_regex("https?").fullmatch(true));
            let host = tc.draw(
                gs::from_regex(
                    "(127[.]0[.]0[.]1|localhost|\\[::1\\]|example[.]test|127[.]0[.]0[.]1[.][a-z]{3}[.]test)",
                )
                .fullmatch(true),
            );
            let port = tc.draw(gs::integers::<u16>().min_value(1));
            let user = tc.draw(gs::booleans());
            let path = tc.draw(
                gs::from_regex("(/api/resource/[A-Za-z]{2,8}|@evil[.]example/x|api/x|https://evil[.]example/x)")
                    .fullmatch(true),
            );
            let auth = if user { "user:pass@" } else { "" };
            let base = format!("{scheme}://{auth}{host}:{port}");
            let loopback = matches!(host.as_str(), "127.0.0.1" | "localhost" | "[::1]");
            let ok_url = !user && (scheme == "https" || loopback) && path.starts_with('/');
            assert_eq!(checked_url(&base, &path).is_ok(), ok_url, "{base} {path}");
            let word =
                tc.draw(gs::from_regex("[A-Z][a-z]{2,8}( [A-Z][a-z]{2,6})?").fullmatch(true));
            assert_eq!(
                validate_doctype_segment(&word),
                Ok(word.replace(' ', "%20"))
            );
            let bad = tc.draw(
                gs::from_regex("(|[.]|[.][.]|[.][.]/[A-Za-z]+|[A-Z][a-z]{2,6}(/x|[?]a=1|#f|%2f))")
                    .fullmatch(true),
            );
            assert!(validate_doctype_segment(&bad).is_err(), "{bad}");
            let k1 = tc.draw(gs::from_regex("[a-z]{1,4}").fullmatch(true));
            let k2 = tc.draw(gs::from_regex("[a-z]{1,4}").fullmatch(true));
            let val = tc.draw(gs::from_regex("[a-z0-9]{1,8}").fullmatch(true));
            let key = format!("{k1}/{k2}~x");
            let obj = RuntimeValue::from_json_text(serde_json::json!({&key: &val}).to_string())
                .expect("obj");
            assert_eq!(object_text(&obj, &key), Ok(val.as_str()));
            Ok(())
        });
    }
}
