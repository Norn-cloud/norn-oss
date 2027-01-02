mod delta;

use clap::{Args, Subcommand};
use serde_json::{Value, json};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

const MAX_BODY: usize = 1 << 20;

#[derive(Debug, Args)]
pub(super) struct CellArgs {
    #[command(subcommand)]
    command: CellCommand,
}

impl CellArgs {
    pub(super) const fn wants_json(&self) -> bool {
        match &self.command {
            CellCommand::Plan(target) | CellCommand::Apply { target, .. } => target.json,
            CellCommand::Backup(args) => args.json,
            CellCommand::Restore(args) => args.json,
            CellCommand::Convert(args) => args.json,
            CellCommand::VerifyProof(args) => args.json,
        }
    }
}

#[derive(Debug, Args, Default)]
pub(super) struct Target {
    #[command(flatten)]
    pub(super) destination: TargetDestination,
    #[doc = " Named target profile in `norn.json` (`targets.<NAME>`); defaults to `defaultTarget` when omitted."]
    #[arg(id = "target", long = "target", value_name = "TARGET")]
    pub(super) profile: Option<String>,
    #[command(flatten)]
    pub(super) source_input: TargetSource,
    #[command(flatten)]
    pub(super) credentials: TargetCredentials,
    #[doc = " Print the cell's JSON documents instead of the summary."]
    #[arg(long)]
    pub(super) json: bool,
    #[doc = " Artifact JSON files, or directories of them (every `*.json`, by name)."]
    #[arg(conflicts_with = "source", required_unless_present = "source")]
    pub(super) paths: Vec<PathBuf>,
}

#[derive(Debug, Args, Default)]
pub(super) struct TargetCredentials {
    #[doc = " Environment variable holding a host bearer token; never a token argument."]
    #[arg(long, conflicts_with = "email")]
    pub(super) token_env: Option<String>,
    #[doc = " Sign in to Studio as this user (with `--password-env`), and call the"]
    #[doc = " cell through Studio's proxy as that user."]
    #[arg(long, requires = "password_env")]
    pub(super) email: Option<String>,
    #[doc = " Environment variable holding the Studio password; never a password argument."]
    #[arg(long, requires = "email")]
    pub(super) password_env: Option<String>,
}

#[derive(Debug, Args, Default)]
pub(super) struct TargetSource {
    #[doc = " `TypeScript` (`.ts`, `.tsx`) authoring file or directory to compile in-process and push directly."]
    #[arg(long, conflicts_with = "paths", required_unless_present = "paths")]
    pub(super) source: Option<PathBuf>,
    #[doc = " Promote `NORN-AUTHORING-UNSAFE-ZEN` warnings to hard errors when compiling `--source`."]
    #[arg(long, requires = "source")]
    pub(super) forbid_unsafe_zen: bool,
    #[doc = " Optional path to `tools/norn-ts` containing pinned `node_modules/effect` when compiling `--source`."]
    #[arg(long, requires = "source")]
    pub(super) tool_root: Option<PathBuf>,
}

#[derive(Debug, Args, Default)]
pub(super) struct TargetDestination {
    #[doc = " The cell's base URL: the host itself, or Studio's proxy"]
    #[doc = " (for example <https://studio.example/api/host>). Falls back to `norn.json` target profile when omitted."]
    #[arg(long)]
    pub(super) url: Option<String>,
    #[doc = " Organization scope (`scope.orgId`). Falls back to `norn.json` target profile or `scope.orgId` when omitted."]
    #[arg(long)]
    pub(super) org: Option<String>,
    #[doc = " Environment scope (`scope.environmentId`). Falls back to `norn.json` target profile or `scope.environmentId` when omitted."]
    #[arg(long)]
    pub(super) env: Option<String>,
}

#[derive(Debug, Subcommand)]
enum CellCommand {
    #[doc = " Show what installing the pack over the cell's active definitions"]
    #[doc = " would change; the cell checks it and writes nothing."]
    Plan(Target),
    #[doc = " Install the pack over the cell's active definitions as the next"]
    #[doc = " revision: planned first, then applied against the planned revision."]
    Apply {
        #[command(flatten)]
        target: Target,
        #[doc = " The revision the change was planned against; without it the"]
        #[doc = " command plans first and applies against that plan."]
        #[arg(long)]
        expected_version: Option<u64>,
    },
    #[doc = " Export a local SQLite cell's proven commit journal to a content-addressed backup directory."]
    Backup(crate::cell_ops::BackupArgs),
    #[doc = " Diagnose or rebuild a local SQLite cell's proven history prefix into an absent target file."]
    Restore(crate::cell_ops::RestoreArgs),
    #[doc = " Move a local SQLite cell file to this release's storage layout. The file as it was stays beside it."]
    Convert(crate::cell_ops::ConvertArgs),
    #[doc = " Verify an RFC 6962 receipt inclusion or consistency proof against retained checkpoints."]
    VerifyProof(crate::cell_ops::VerifyProofArgs),
}

pub(super) type Artifact = Box<serde_json::value::RawValue>;

fn artifacts(paths: &[PathBuf]) -> Result<Vec<Artifact>, String> {
    let limit = u64::try_from(norn_api::route_table::DEFINITION_CHANGE_MAX_BODY_BYTES)
        .map_err(|err| err.to_string())?;
    artifacts_with_limit(paths, limit)
}

fn artifacts_with_limit(paths: &[PathBuf], limit: u64) -> Result<Vec<Artifact>, String> {
    let mut budget = limit;
    let mut read = Vec::new();
    for path in paths {
        read_path(path, &mut budget, &mut read)?;
    }
    if read.is_empty() {
        return Err("no artifact files".to_owned());
    }
    Ok(read)
}

#[cfg(unix)]
fn collect_json_names(
    dir: &std::fs::File,
    shown: &Path,
    name_budget: usize,
) -> Result<Vec<std::ffi::CString>, String> {
    use std::ffi::{CString, OsStr};
    use std::os::unix::ffi::OsStrExt as _;
    let err = |e| format!("{}: {e}", shown.display());
    let (mut names, mut retained) = (Vec::new(), 0usize);
    for entry in rustix::fs::Dir::read_from(dir).map_err(err)? {
        let name = entry.map_err(err)?.file_name().to_owned();
        if Path::new(OsStr::from_bytes(name.to_bytes())).extension() != Some(OsStr::new("json")) {
            continue;
        }
        let bytes = name.as_bytes().len().saturating_add(size_of::<CString>());
        retained = retained
            .checked_add(bytes)
            .filter(|&total| total <= name_budget)
            .ok_or_else(|| {
                format!(
                    "{}: directory listing exceeds {name_budget} bytes",
                    shown.display()
                )
            })?;
        names.push(name);
    }
    names.sort();
    Ok(names)
}

#[cfg(unix)]
fn read_path(path: &Path, budget: &mut u64, read: &mut Vec<Artifact>) -> Result<(), String> {
    use std::os::unix::ffi::OsStrExt as _;
    let shown = path.display();
    let raw = path.as_os_str().as_bytes();
    let must_be_dir = raw.ends_with(b"/") || raw.ends_with(b"/.");
    let target: PathBuf = path.components().collect();
    let opened = open_no_follow(rustix::fs::CWD, &target).map_err(|e| format!("{shown}: {e}"))?;
    let kind = opened
        .metadata()
        .map_err(|e| format!("{shown}: {e}"))?
        .file_type();
    if kind.is_file() {
        if must_be_dir {
            return Err(format!("{shown}: not a directory"));
        }
        read.push(artifact(path, opened, budget)?);
        return Ok(());
    }
    if !kind.is_dir() {
        return Err(format!("{shown}: not a regular file or directory"));
    }
    for name in collect_json_names(&opened, path, MAX_BODY)? {
        let child = path.join(std::ffi::OsStr::from_bytes(name.to_bytes()));
        let file = open_no_follow(&opened, name.as_c_str())
            .map_err(|e| format!("{}: {e}", child.display()))?;
        let regular = file
            .metadata()
            .map_err(|e| format!("{}: {e}", child.display()))?
            .is_file();
        if !regular {
            return Err(format!("{}: not a regular file", child.display()));
        }
        read.push(artifact(&child, file, budget)?);
    }
    Ok(())
}

#[cfg(not(unix))]
fn read_path(path: &Path, _budget: &mut u64, _read: &mut Vec<Artifact>) -> Result<(), String> {
    Err(format!(
        "{}: pack reads need no-follow opens, which this client supports only on Unix",
        path.display()
    ))
}

#[cfg(unix)]
fn open_no_follow<P: rustix::path::Arg>(
    dir: impl std::os::fd::AsFd,
    name: P,
) -> Result<std::fs::File, String> {
    use rustix::fs::{Mode, OFlags};
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    rustix::fs::openat(dir, name, flags, Mode::empty())
        .map(std::fs::File::from)
        .map_err(|e| {
            if e == rustix::io::Errno::LOOP {
                "links are refused".to_owned()
            } else {
                e.to_string()
            }
        })
}

pub(crate) fn read_file_bytes_bounded(
    path: &Path,
    file: std::fs::File,
    limit: u64,
    label: &str,
) -> Result<Vec<u8>, String> {
    let shown = path.display();
    let mut bytes = Vec::new();
    file.take(limit.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{shown}: {e}"))?;
    let used = u64::try_from(bytes.len()).map_err(|e| format!("{shown}: {e}"))?;
    if used > limit {
        return Err(format!("{shown}: exceeds the {label}"));
    }
    Ok(bytes)
}

pub(crate) fn read_file_bounded(
    path: &Path,
    file: std::fs::File,
    limit: u64,
    label: &str,
) -> Result<String, String> {
    let bytes = read_file_bytes_bounded(path, file, limit, label)?;
    String::from_utf8(bytes).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(unix)]
pub(crate) fn open_regular_file_no_follow(path: &Path) -> Result<std::fs::File, String> {
    use std::os::unix::ffi::OsStrExt as _;
    let shown = path.display();
    let raw = path.as_os_str().as_bytes();
    if raw.ends_with(b"/") || raw.ends_with(b"/.") {
        return Err(format!("{shown}: not a regular file"));
    }
    let target: PathBuf = path.components().collect();
    let opened = open_no_follow(rustix::fs::CWD, &target).map_err(|e| format!("{shown}: {e}"))?;
    let regular = opened
        .metadata()
        .map_err(|e| format!("{shown}: {e}"))?
        .is_file();
    if !regular {
        return Err(format!("{shown}: not a regular file"));
    }
    Ok(opened)
}

#[cfg(not(unix))]
pub(crate) fn open_regular_file_no_follow(path: &Path) -> Result<std::fs::File, String> {
    let shown = path.display();
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("{shown}: {e}"))?;
    if meta.file_type().is_symlink() {
        return Err(format!("{shown}: links are refused"));
    }
    if !meta.is_file() {
        return Err(format!("{shown}: not a regular file"));
    }
    let file = std::fs::File::open(path).map_err(|e| format!("{shown}: {e}"))?;
    if !file
        .metadata()
        .map_err(|e| format!("{shown}: {e}"))?
        .is_file()
    {
        return Err(format!("{shown}: not a regular file"));
    }
    Ok(file)
}

#[cfg(not(unix))]
pub(crate) fn read_regular_file_bytes_bounded(
    path: &Path,
    limit: u64,
    label: &str,
) -> Result<Vec<u8>, String> {
    let opened = open_regular_file_no_follow(path)?;
    read_file_bytes_bounded(path, opened, limit, label)
}

pub(crate) fn read_regular_file_bounded(
    path: &Path,
    limit: u64,
    label: &str,
) -> Result<String, String> {
    let opened = open_regular_file_no_follow(path)?;
    read_file_bounded(path, opened, limit, label)
}

#[cfg(unix)]
pub(crate) fn read_open_json_dir(
    opened: &std::fs::File,
    dir: &Path,
    total_limit: u64,
    label: &str,
) -> Result<Vec<String>, String> {
    use std::os::unix::ffi::OsStrExt as _;
    let mut budget = total_limit;
    let mut documents = Vec::new();
    for name in collect_json_names(opened, dir, MAX_BODY)? {
        let child = dir.join(std::ffi::OsStr::from_bytes(name.to_bytes()));
        let file = open_no_follow(opened, name.as_c_str())
            .map_err(|e| format!("{}: {e}", child.display()))?;
        let regular = file
            .metadata()
            .map_err(|e| format!("{}: {e}", child.display()))?
            .is_file();
        if !regular {
            return Err(format!("{}: not a regular file", child.display()));
        }
        let text = read_file_bounded(&child, file, budget, label)?;
        let used = u64::try_from(text.len()).map_err(|e| format!("{}: {e}", child.display()))?;
        budget = budget
            .checked_sub(used)
            .ok_or_else(|| format!("definition set exceeds the {label}"))?;
        documents.push(text);
    }
    Ok(documents)
}

#[cfg(not(unix))]
fn read_json_dir_bounded(dir: &Path, total_limit: u64, label: &str) -> Result<Vec<String>, String> {
    let shown = dir.display();
    let meta = std::fs::symlink_metadata(dir).map_err(|e| format!("{shown}: {e}"))?;
    if meta.file_type().is_symlink() {
        return Err(format!("{shown}: links are refused"));
    }
    if !meta.is_dir() {
        return Err(format!("{shown}: not a directory"));
    }
    let mut paths = std::fs::read_dir(dir)
        .map_err(|e| format!("{shown}: {e}"))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("{shown}: {e}"))?;
    paths.sort();
    let mut budget = total_limit;
    let mut documents = Vec::new();
    for path in paths.into_iter().filter(|path| {
        path.extension()
            .is_some_and(|extension| extension == "json")
    }) {
        let text = read_regular_file_bounded(&path, budget, label)?;
        let used = u64::try_from(text.len()).map_err(|e| format!("{}: {e}", path.display()))?;
        budget = budget
            .checked_sub(used)
            .ok_or_else(|| format!("definition set exceeds the {label}"))?;
        documents.push(text);
    }
    Ok(documents)
}

#[cfg(unix)]
pub(super) fn read_file_or_json_dir_bounded(
    path: &Path,
    total_limit: u64,
    label: &str,
) -> Result<String, String> {
    use std::os::unix::ffi::OsStrExt as _;
    let shown = path.display();
    let raw = path.as_os_str().as_bytes();
    let must_be_dir = raw.ends_with(b"/") || raw.ends_with(b"/.");
    let target: PathBuf = path.components().collect();
    let opened = open_no_follow(rustix::fs::CWD, &target).map_err(|e| format!("{shown}: {e}"))?;
    let kind = opened
        .metadata()
        .map_err(|e| format!("{shown}: {e}"))?
        .file_type();
    if kind.is_file() {
        if must_be_dir {
            return Err(format!("{shown}: not a directory"));
        }
        return read_file_bounded(path, opened, total_limit, label);
    }
    if !kind.is_dir() {
        return Err(format!("{shown}: not a regular file or directory"));
    }
    let documents = read_open_json_dir(&opened, path, total_limit, label)?;
    Ok(format!("[{}]", documents.join(",")))
}

#[cfg(not(unix))]
pub(super) fn read_file_or_json_dir_bounded(
    path: &Path,
    total_limit: u64,
    label: &str,
) -> Result<String, String> {
    let shown = path.display();
    let meta = std::fs::symlink_metadata(path).map_err(|e| format!("{shown}: {e}"))?;
    if meta.file_type().is_symlink() {
        return Err(format!("{shown}: links are refused"));
    }
    if meta.is_file() {
        return read_regular_file_bounded(path, total_limit, label);
    }
    if !meta.is_dir() {
        return Err(format!("{shown}: not a regular file or directory"));
    }
    let documents = read_json_dir_bounded(path, total_limit, label)?;
    Ok(format!("[{}]", documents.join(",")))
}

pub(super) fn read_bounded_response(
    reader: impl std::io::Read,
    limit: u64,
    label: &str,
) -> Result<String, String> {
    let mut text = String::new();
    reader
        .take(limit.saturating_add(1))
        .read_to_string(&mut text)
        .map_err(|_error| format!("{label} could not be read"))?;
    let used = u64::try_from(text.len()).map_err(|_error| format!("{label} exceeds size limit"))?;
    if used > limit {
        return Err(format!("{label} exceeds size limit"));
    }
    Ok(text)
}

#[cfg(unix)]
fn artifact(path: &Path, file: std::fs::File, budget: &mut u64) -> Result<Artifact, String> {
    let shown = path.display();
    let mut text = String::new();
    file.take(budget.saturating_add(1))
        .read_to_string(&mut text)
        .map_err(|e| format!("{shown}: {e}"))?;
    let used = u64::try_from(text.len()).map_err(|e| format!("{shown}: {e}"))?;
    *budget = budget
        .checked_sub(used)
        .ok_or_else(|| format!("{shown}: the pack exceeds its definition-change size bound"))?;
    serde_json::value::RawValue::from_string(text).map_err(|e| format!("{shown}: not JSON: {e}"))
}

pub(super) struct Endpoint {
    uri: ureq::http::Uri,
}

impl Endpoint {
    pub(super) fn parse(url: &str) -> Result<Self, String> {
        if url.contains('#') {
            return Err("URL must not contain a fragment".into());
        }
        let uri: ureq::http::Uri = url.parse().map_err(|_e| "URL is not valid")?;
        let authority = uri.authority().ok_or("URL must be absolute")?;
        if authority.as_str().contains('@') {
            return Err("URL must not contain credentials".into());
        }
        check_authority(authority)?;
        let endpoint = Self { uri };
        if !endpoint.is_https() && !endpoint.is_http() {
            return Err("URL must use http or https".into());
        }
        Ok(endpoint)
    }

    pub(super) fn is_https(&self) -> bool {
        self.uri
            .scheme_str()
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https"))
    }

    fn is_http(&self) -> bool {
        self.uri
            .scheme_str()
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("http"))
    }

    fn host(&self) -> &str {
        let host = self.uri.host().unwrap_or_default();
        host.strip_prefix('[')
            .and_then(|inner| inner.strip_suffix(']'))
            .unwrap_or(host)
    }

    pub(super) fn has_query(&self) -> bool {
        self.uri.query().is_some()
    }

    pub(super) fn is_loopback_http(&self) -> bool {
        let host = self.host();
        self.is_http()
            && (host.eq_ignore_ascii_case("localhost")
                || host
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback()))
    }

    fn carries_credentials(&self) -> bool {
        self.is_https() || self.is_loopback_http()
    }

    pub(super) fn configure(
        &self,
        builder: ureq::config::ConfigBuilder<ureq::typestate::AgentScope>,
    ) -> ureq::config::ConfigBuilder<ureq::typestate::AgentScope> {
        let builder = builder.tls_config(norn_api::http_server::post_quantum_tls_config());
        if self.is_loopback_http() {
            builder.proxy(None)
        } else {
            builder
        }
    }

    fn origin(&self) -> String {
        format!(
            "{}://{}",
            self.uri.scheme_str().unwrap_or_default(),
            self.uri
                .authority()
                .map_or("", ureq::http::uri::Authority::as_str)
        )
    }
}

struct Client {
    agent: ureq::Agent,
    base: String,
    org: String,
    env: String,
    authorization: Option<String>,
    cookie: Option<String>,
    origin: String,
}

fn check_authority(authority: &ureq::http::uri::Authority) -> Result<(), String> {
    let host = authority.host();
    if host.is_empty() {
        return Err("URL names no host".into());
    }
    if let Some(literal) = host.strip_prefix('[') {
        let valid = literal
            .strip_suffix(']')
            .is_some_and(|inner| inner.parse::<std::net::Ipv6Addr>().is_ok());
        if !valid {
            return Err("URL has a malformed IPv6 host".into());
        }
    } else if host.contains(['[', ']']) {
        return Err("URL has a malformed host".into());
    }
    let rest = authority
        .as_str()
        .strip_prefix(host)
        .ok_or("URL has a malformed authority")?;
    if rest.is_empty() {
        return Ok(());
    }
    let port = rest
        .strip_prefix(':')
        .filter(|digits| !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|digits| digits.parse::<u16>().ok());
    if port.is_some() && port == authority.port_u16() {
        Ok(())
    } else {
        Err("URL has an invalid port".into())
    }
}

impl Client {
    fn new(target: &crate::cell_source::ResolvedTarget) -> Result<Self, String> {
        let base = target.url.trim_end_matches('/').to_owned();
        let endpoint = Endpoint::parse(&base)?;
        if endpoint.has_query() {
            return Err("URL must not contain a query".into());
        }
        let agent: ureq::Agent = endpoint
            .configure(ureq::Agent::config_builder())
            .http_status_as_error(false)
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(120)))
            .build()
            .into();
        if (target.token_env.is_some() || target.email.is_some()) && !endpoint.carries_credentials()
        {
            return Err("credentials are sent only over HTTPS (or HTTP to loopback)".into());
        }
        let authorization = match &target.token_env {
            Some(variable) => Some(format!(
                "Bearer {}",
                std::env::var(variable)
                    .map_err(|_e| "token environment variable is unavailable")?
            )),
            None => None,
        };
        let mut client = Self {
            agent,
            base,
            org: target.org.clone(),
            env: target.env.clone(),
            authorization,
            cookie: None,
            origin: endpoint.origin(),
        };
        if let (Some(email), Some(variable)) = (&target.email, &target.password_env) {
            let password = std::env::var(variable)
                .map_err(|_e| "password environment variable is unavailable")?;
            client.cookie = Some(client.sign_in(email, &password)?);
        }
        Ok(client)
    }

    fn sign_in(&self, email: &str, password: &str) -> Result<String, String> {
        let body = json!({ "email": email, "password": password }).to_string();
        let response = self
            .agent
            .post(format!("{}/api/auth/sign-in/email", self.origin))
            .header("content-type", "application/json")
            .header("origin", &self.origin)
            .send(body.as_bytes())
            .map_err(|_e| "the Studio sign-in request failed")?;
        if !response.status().is_success() {
            return Err(format!("Studio sign-in refused ({})", response.status()));
        }
        let cookie_header = collect_cookies(response.headers())
            .ok_or_else(|| "Studio sign-in returned no session".to_owned())?;
        Ok(cookie_header)
    }

    fn post(
        &self,
        path: &str,
        body: &str,
        encoded: bool,
        offer: bool,
    ) -> Result<(u16, Value, Option<String>), String> {
        use norn_api::runtime::delta::{CODING, DIGEST, OFFER};
        let url = format!(
            "{}{path}?orgId={}&environmentId={}",
            self.base,
            encode(&self.org),
            encode(&self.env)
        );
        let mut call = self
            .agent
            .post(&url)
            .header("content-type", "application/json")
            .header("accept", "application/json");
        if encoded {
            call = call.header("content-encoding", CODING);
        }
        if offer {
            call = call.header(OFFER, CODING);
        }
        if let Some(authorization) = &self.authorization {
            call = call.header("authorization", authorization);
        }
        if let Some(cookie) = &self.cookie {
            call = call.header("cookie", cookie).header("origin", &self.origin);
        }
        let mut response = call
            .send(body.as_bytes())
            .map_err(|_e| format!("the request to {path} failed"))?;
        let status = response.status().as_u16();
        if encoded && matches!(status, 400 | 415) {
            return Ok((status, Value::Null, None));
        }
        let text = read_bounded_response(
            response.body_mut().as_reader(),
            16 * 1024 * 1024,
            &format!("{path} response"),
        )?;
        let value = serde_json::from_str(&text)
            .map_err(|_e| format!("{path} answered {status} with a non-JSON body"))?;
        let digest = response
            .headers()
            .get(DIGEST)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned);
        Ok((status, value, digest))
    }
}

fn collect_cookies(headers: &ureq::http::HeaderMap) -> Option<String> {
    let mut cookies: Vec<(String, String)> = Vec::new();
    for header in headers.get_all("set-cookie") {
        let Ok(raw) = header.to_str() else {
            continue;
        };
        let Some(pair) = raw.split(';').next().map(str::trim) else {
            continue;
        };
        let Some((name, value)) = pair.split_once('=') else {
            continue;
        };
        let name = name.trim();
        let value = value.trim();
        if name.is_empty() {
            continue;
        }
        if let Some(existing) = cookies.iter_mut().find(|(k, _)| k == name) {
            value.clone_into(&mut existing.1);
        } else {
            cookies.push((name.to_owned(), value.to_owned()));
        }
    }
    if cookies.is_empty() {
        return None;
    }
    let joined = cookies
        .into_iter()
        .map(|(name, value)| format!("{name}={value}"))
        .collect::<Vec<_>>()
        .join("; ");
    Some(joined)
}

pub(super) fn encode(value: &str) -> String {
    let hex = |nibble: u8| {
        char::from(if nibble < 10 {
            b'0'.saturating_add(nibble)
        } else {
            b'A'.saturating_add(nibble.saturating_sub(10))
        })
    };
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(hex(byte >> 4));
            out.push(hex(byte & 0x0F));
        }
    }
    out
}

use crate::cell_render::{answer, plan_summary, text};

fn bounded(body: String) -> Result<String, String> {
    if body.len() > norn_api::route_table::DEFINITION_CHANGE_MAX_BODY_BYTES {
        return Err("the pack exceeds the cell's 8 MiB definitions-change bound".into());
    }
    Ok(body)
}

fn with_version(mut body: String, version: u64) -> Result<String, String> {
    use std::fmt::Write as _;
    if body.pop() != Some('}') {
        return Err("the definitions request is incomplete".into());
    }
    body.reserve_exact(42);
    write!(body, r#","expectedVersion":{version}}}"#).map_err(|error| error.to_string())?;
    bounded(body)
}

#[derive(serde::Serialize)]
#[serde(untagged)]
enum Request<'a> {
    Full { artifacts: &'a [Artifact] },
    Delta(norn_api::runtime::delta::Change<'a>),
}

fn body(request: &Request<'_>) -> Result<String, String> {
    bounded(serde_json::to_string(request).map_err(|e| e.to_string())?)
}

fn load_pack(
    target: &Target,
    resolved: &crate::cell_source::ResolvedTarget,
) -> Result<Vec<Artifact>, String> {
    if let Some(source_path) = &target.source_input.source {
        crate::cell_source::compile_source_artifacts(
            source_path,
            resolved,
            target.source_input.forbid_unsafe_zen,
            target.source_input.tool_root.as_deref(),
        )
    } else {
        artifacts(&target.paths)
    }
}

fn post_plan(
    client: &Client,
    pack: &[Artifact],
    source: bool,
) -> Result<(u16, Value, delta::Snapshot), String> {
    let (status, plan, snapshot) = delta::Snapshot::plan(client, pack)?;
    if source
        && (400..500).contains(&status)
        && let Some(retried_pack) =
            crate::cell_source::remove_remote_shadowed_source_stubs(pack, &plan)
    {
        drop(snapshot);
        return delta::Snapshot::plan(client, &retried_pack);
    }
    Ok((status, plan, snapshot))
}

pub(super) fn execute(args: &CellArgs) -> Result<(String, bool), String> {
    match &args.command {
        CellCommand::Plan(target) => {
            let resolved = crate::cell_source::resolve_target(target)?;
            let pack = load_pack(target, &resolved)?;
            let client = Client::new(&resolved)?;
            let _stage = crate::cache::stage("hosted_plan");
            let (status, plan, _) =
                post_plan(&client, &pack, target.source_input.source.is_some())?;
            Ok(answer(target.json, status, &plan, plan_summary))
        }
        CellCommand::Apply {
            target,
            expected_version,
        } => {
            let resolved = crate::cell_source::resolve_target(target)?;
            let pack = load_pack(target, &resolved)?;
            let client = Client::new(&resolved)?;
            let mut shown = String::new();
            let source = target.source_input.source.is_some();
            let (snapshot, expected) = if let (false, Some(version)) = (source, expected_version) {
                (delta::Snapshot::plain(&pack)?, *version)
            } else {
                let (status, plan, planned) = post_plan(&client, &pack, source)?;
                let (text, accepted) = answer(target.json, status, &plan, plan_summary);
                if !accepted {
                    return Ok((text, false));
                }
                let expected = if let Some(version) = expected_version {
                    *version
                } else {
                    shown.push_str(&text);
                    shown.push('\n');
                    plan.get("baseVersion")
                        .and_then(Value::as_u64)
                        .ok_or("the plan names no base revision")?
                };
                (planned, expected)
            };
            drop(pack);
            let (status, applied) = snapshot.apply(&client, expected)?;
            let (text, accepted) = answer(target.json, status, &applied, |applied| {
                format!(
                    "{} revision {} over {} (receipt sha256 {}, commit {})",
                    if text(applied, "outcome") == "unchanged" {
                        "unchanged: already at"
                    } else {
                        "installed"
                    },
                    text(applied, "definitionsVersion"),
                    text(applied, "previousVersion"),
                    text(applied, "receiptSha256"),
                    text(applied, "commitSeq"),
                )
            });
            shown.push_str(&text);
            Ok((shown, accepted))
        }
        CellCommand::Backup(backup) => crate::cell_ops::execute_backup(backup),
        CellCommand::Restore(restore) => crate::cell_ops::execute_restore(restore),
        CellCommand::Convert(convert) => crate::cell_ops::execute_convert(convert),
        CellCommand::VerifyProof(verify) => crate::cell_ops::execute_verify_proof(verify),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "fixture assertions")]
mod tests {
    use super::*;
    use norn_testkit::hegel::generators as gs;

    #[cfg(unix)]
    fn scratch(name: &str) -> Result<PathBuf, std::io::Error> {
        let dir = std::env::temp_dir().join(format!("norn-cli-cell-{}-{name}", std::process::id()));
        if dir.exists() {
            std::fs::remove_dir_all(&dir)?;
        }
        std::fs::create_dir_all(&dir)?;
        Ok(dir)
    }

    #[test]
    fn credentials_and_proxy_follow_transport_policy() {
        crate::test_support::assert_hegel(256, |tc| {
            let host = tc.draw(gs::from_regex("(localhost|127[.]0[.]0[.]1|\\[::1\\]|[a-z]{1,10}[.]example|localhost[.]example|127[.]0[.]0[.]1[.]example)"));
            let scheme = tc.draw(gs::from_regex("https?|ftp"));
            let port = tc.draw(gs::integers::<u16>().min_value(1).max_value(65535));
            let user = tc.draw(gs::booleans());
            let prefix = if user { "user:secret@" } else { "" };
            let url = format!("{scheme}://{prefix}{host}:{port}/api/host");
            let endpoint = Endpoint::parse(&url);
            assert_eq!(endpoint.is_ok(), !user && scheme != "ftp");
            if let Ok(endpoint) = endpoint {
                let direct = scheme == "http"
                    && matches!(host.as_str(), "localhost" | "127.0.0.1" | "[::1]");
                assert_eq!(endpoint.carries_credentials(), scheme == "https" || direct);
                let proxy = ureq::Proxy::new("http://proxy.example:3128").unwrap();
                let config = endpoint
                    .configure(ureq::Agent::config_builder().proxy(Some(proxy)))
                    .build();
                assert_eq!(config.proxy().is_none(), direct);
            }
            Ok(())
        });
    }

    #[cfg(unix)]
    #[test]
    fn definition_change_pack_accepts_four_megabytes_and_refuses_over_eight()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = scratch("definition-change-bound")?;
        let pack = root.join("pack");
        std::fs::create_dir(&pack)?;
        let payload = format!(
            r#"{{"artifactId":"demo.entity","padding":"{}"}}"#,
            "x".repeat(4_200_000)
        );
        std::fs::write(pack.join("demo.json"), &payload)?;
        let artifacts = artifacts(std::slice::from_ref(&pack))?;
        let encoded = body(&Request::Full {
            artifacts: &artifacts,
        })?;
        assert!(encoded.len() > MAX_BODY);
        assert!(encoded.len() <= norn_api::route_table::DEFINITION_CHANGE_MAX_BODY_BYTES);

        let oversized = serde_json::value::RawValue::from_string(format!(
            r#"{{"artifactId":"demo.entity","padding":"{}"}}"#,
            "x".repeat(norn_api::route_table::DEFINITION_CHANGE_MAX_BODY_BYTES)
        ))?;
        assert!(
            body(&Request::Full {
                artifacts: &[oversized]
            })
            .is_err()
        );
        std::fs::remove_dir_all(&root)?;
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn linked_or_oversized_packs_are_refused_not_followed() {
        crate::test_support::assert_hegel(6, |tc| {
            let pad = tc.draw(
                gs::integers::<usize>()
                    .min_value(550_000)
                    .max_value(699_999),
            );
            let sym_name = tc.draw(gs::from_regex("s[a-z]{3,8}[.]json").fullmatch(true));
            let root = scratch("refused")?;
            let [pack, budget, outside, linked] =
                ["pack", "budget", "outside", "linked"].map(|n| root.join(n));
            for dir in [&pack, &budget, &outside] {
                std::fs::create_dir(dir)?;
            }
            std::fs::write(outside.join("a.json"), r#"{"secret":true}"#)?;
            std::fs::write(pack.join("a.json"), "{}")?;
            std::os::unix::fs::symlink(outside.join("a.json"), pack.join(&sym_name))?;
            std::os::unix::fs::symlink(&outside, &linked)?;
            for name in ["a.json", "b.json"] {
                std::fs::write(budget.join(name), format!("{}{{}}", " ".repeat(pad)))?;
            }
            let (file, slash) = (outside.join("a.json"), |p: &PathBuf| {
                PathBuf::from(format!("{}/", p.display()))
            });
            for (path, needles) in [
                (pack.clone(), sym_name.as_str()),
                (budget, "b.json|exceeds"),
                (linked.clone(), "links are refused"),
                (slash(&linked), "links are refused"),
                (linked.join("."), "links are refused"),
                (slash(&file), "not a directory"),
                (file.join("."), "not a directory"),
            ] {
                let refused = artifacts_with_limit(std::slice::from_ref(&path), 1 << 20)
                    .err()
                    .ok_or_else(|| format!("read {}", path.display()))?;
                assert!(needles.split('|').all(|n| refused.contains(n)), "{refused}");
            }
            assert!(artifacts(&[pack.join(&sym_name)]).is_err());
            #[cfg(target_os = "linux")]
            {
                let fifo_dir = root.join("fifo");
                std::fs::create_dir(&fifo_dir)?;
                rustix::fs::mkfifoat(
                    rustix::fs::CWD,
                    fifo_dir.join(&sym_name),
                    rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
                )?;
                let err = artifacts(std::slice::from_ref(&fifo_dir))
                    .err()
                    .ok_or("a FIFO artifact was read")?;
                assert!(err.contains("not a regular file"), "{err}");
            }
            std::fs::remove_dir_all(&root)?;
            Ok(())
        });
    }

    #[cfg(unix)]
    #[test]
    fn directory_listing_memory_is_bounded_while_enumerating() {
        crate::test_support::assert_hegel(16, |tc| {
            let names = tc.draw(
                gs::vecs(gs::from_regex("[a-z]{2,12}[.]json").fullmatch(true))
                    .min_size(1)
                    .max_size(6)
                    .unique(true),
            );
            let pack = scratch("dir-names")?;
            let total: usize = names
                .iter()
                .map(|n| {
                    n.len()
                        .saturating_add(std::mem::size_of::<std::ffi::CString>())
                })
                .sum();
            for name in &names {
                std::fs::write(pack.join(name), "{}")?;
            }
            let dir = open_no_follow(rustix::fs::CWD, &pack)?;
            assert_eq!(collect_json_names(&dir, &pack, total)?.len(), names.len());
            let dir = open_no_follow(rustix::fs::CWD, &pack)?;
            let refused = collect_json_names(&dir, &pack, total.saturating_sub(1))
                .err()
                .ok_or("oversized directory listing was retained")?;
            assert!(refused.contains("directory listing exceeds"), "{refused}");
            std::fs::remove_dir_all(&pack)?;
            Ok(())
        });
    }

    #[cfg(unix)]
    #[test]
    fn oracle_plan_and_apply_send_one_snapshot_with_exact_numbers() {
        crate::test_support::assert_hegel(8, |tc| {
            let amount = tc.draw(gs::from_regex("[1-9][0-9]{0,6}[.][0-9]{14,20}1"));
            let expected = tc.draw(gs::integers::<u32>());
            let pack = scratch("snapshot")?;
            std::fs::write(
                pack.join("a.json"),
                format!(r#"{{"artifactId":"a","v":1,"amount":{amount}}}"#),
            )?;
            let snapshot = artifacts(std::slice::from_ref(&pack))?;
            std::fs::write(pack.join("a.json"), r#"{"artifactId":"a","v":2}"#)?;
            let plan = body(&Request::Full {
                artifacts: &snapshot,
            })?;
            let apply = with_version(plan.clone(), expected.into())?;
            for sent in [&plan, &apply] {
                assert!(sent.contains(&format!(r#""amount":{amount}"#)), "{sent}");
            }
            let (plan, apply): (Value, Value) =
                (serde_json::from_str(&plan)?, serde_json::from_str(&apply)?);
            assert_eq!(plan.get("artifacts"), apply.get("artifacts"));
            assert_eq!(apply.pointer("/artifacts/0/v"), Some(&json!(1)));
            assert_eq!(apply.get("expectedVersion"), Some(&json!(expected)));
            std::fs::remove_dir_all(&pack)?;
            Ok(())
        });
    }
}
