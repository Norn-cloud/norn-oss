use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::path::{Component, Path, PathBuf};

use clap::Args;
use serde::Deserialize;

use crate::cell::read_regular_file_bounded;

use super::service_units;

#[derive(Debug, Args)]
pub(super) struct CheckServicesArgs {
    #[arg(value_name = "LAYOUT", help = "Service layout JSON")]
    layout: PathBuf,
    #[arg(long, help = "Compare with loaded and running system units")]
    running: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Layout {
    format: String,
    services: Vec<Service>,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Role {
    Business,
    Ingress,
    Gateway,
    Signer,
    Collector,
    Support,
}

impl Role {
    fn is_production(self) -> bool {
        matches!(
            self,
            Self::Business | Self::Ingress | Self::Signer | Self::Gateway
        )
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Service {
    pub(super) unit: String,
    role: Role,
    pub(super) identity: String,
    pub(super) dynamic_user: bool,
    pub(super) command: Vec<String>,
    pub(super) state_directory: Option<PathBuf>,
    pub(super) working_directory: Option<String>,
    pub(super) environment_sha256: Option<String>,
    #[serde(default)]
    pub(super) private_network: bool,
    pub(super) listen: Option<SocketAddr>,
    pub(super) key_server: Option<SocketAddr>,
    pub(super) calls: Vec<SocketAddr>,
    pub(super) requires: Vec<String>,
    #[serde(default)]
    pub(super) wants: Vec<String>,
    pub(super) part_of: Vec<String>,
    pub(super) restart: String,
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.starts_with(['-', '.'])
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_' | b'@'))
}

fn validate_state(path: &Path) -> bool {
    path.to_str().is_some_and(|text| {
        !text.ends_with('/') && !text.contains("//") && text.split('/').all(valid_name)
    }) && path
        .components()
        .all(|item| matches!(item, Component::Normal(_)))
}

fn single_option<'a>(command: &'a [String], key: &str) -> Result<Option<&'a str>, String> {
    let mut args = command.iter().map(String::as_str);
    let mut value = None;
    while let Some(arg) = args.next() {
        if arg == key {
            let next = args
                .next()
                .ok_or_else(|| format!("missing value for {key}"))?;
            if next.starts_with('-') || value.replace(next).is_some() {
                return Err(format!("invalid or repeated {key}"));
            }
        } else if arg.strip_prefix(key).is_some_and(|s| s.starts_with('=')) {
            return Err(format!("use the split spelling of {key}"));
        }
    }
    Ok(value)
}

fn check_command(s: &Service) -> Result<(), String> {
    if s.command
        .first()
        .is_none_or(|program| !Path::new(program).is_absolute())
        || s.command.iter().any(|arg| {
            arg.is_empty()
                || arg.bytes().any(|b| {
                    b.is_ascii_control()
                        || matches!(b, b' ' | b';' | b'\\' | b'\'' | b'"' | b'$' | b'%')
                })
        })
    {
        return Err(format!("{} needs literal command arguments", s.unit));
    }
    let bind = single_option(&s.command, "--bind")?;
    if single_option(&s.command, "--oidc-issuer")?.is_some() {
        return Err(format!(
            "{} cannot verify keys discovered at runtime",
            s.unit
        ));
    }
    let endpoint = |url: &str| {
        let local = url
            .strip_prefix("http://")
            .or_else(|| url.strip_prefix("https://"));
        local
            .and_then(|path| path.split('/').next())
            .and_then(|host| host.parse::<SocketAddr>().ok())
            .ok_or_else(|| format!("{} needs an explicit local endpoint", s.unit))
    };
    if let Some(target) = single_option(&s.command, "--url")?
        && !s.calls.contains(&endpoint(target)?)
    {
        return Err(format!("{} must declare its upstream", s.unit));
    }
    let local_keys = single_option(&s.command, "--jwks-url")?
        .map(endpoint)
        .transpose()?;
    if local_keys != s.key_server {
        return Err(format!("{} key service disagrees with command", s.unit));
    }
    if bind.is_some() || s.role == Role::Business {
        let address = bind.and_then(|v| v.parse::<SocketAddr>().ok());
        if address.is_none() || address != s.listen {
            return Err(format!("{} must bind the declared endpoint", s.unit));
        }
    }
    let data = single_option(&s.command, "--data-dir")?;
    if data.is_some() || s.role == Role::Business {
        let dir = data.and_then(|raw| Path::new(raw).strip_prefix("/var/lib").ok());
        if !dir.is_some_and(|path| {
            validate_state(path)
                && s.state_directory
                    .as_deref()
                    .is_some_and(|state| path.starts_with(state))
        }) {
            return Err(format!("{} state differs from command", s.unit));
        }
    }
    Ok(())
}

fn validate_service(s: &Service) -> Result<(), String> {
    if !valid_name(&s.unit) || !s.unit.ends_with(".service") {
        return Err("invalid unit name".to_owned());
    }
    if !valid_name(&s.identity)
        || matches!(s.identity.as_str(), "root" | "nobody")
        || s.identity.bytes().all(|v| v.is_ascii_digit())
    {
        return Err(format!("{} requires a dedicated identity", s.unit));
    }
    if !matches!(s.restart.as_str(), "always" | "on-failure" | "no") {
        return Err(format!("{} has an unsupported restart mode", s.unit));
    }
    if s.state_directory
        .as_deref()
        .is_some_and(|dir| !validate_state(dir))
        || (s.role == Role::Collector && s.state_directory.is_none())
    {
        return Err(format!("{} requires private state", s.unit));
    }
    if s.environment_sha256.as_deref().is_some_and(|digest| {
        digest.len() != 64
            || !digest
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    }) {
        return Err(format!("{} needs a lowercase environment digest", s.unit));
    }
    if s.working_directory.as_deref().is_some_and(|dir| {
        !dir.strip_prefix('/')
            .is_some_and(|value| validate_state(Path::new(value)))
    }) {
        return Err(format!("{} needs an absolute working directory", s.unit));
    }
    if s.private_network && (s.listen.is_some() || s.key_server.is_some() || !s.calls.is_empty()) {
        return Err(format!("{} needs the host loopback network", s.unit));
    }
    for endpoint in s.listen.iter().chain(&s.key_server).chain(&s.calls) {
        if !endpoint.ip().is_loopback() || endpoint.port() == 0 {
            return Err(format!("{} requires concrete local endpoints", s.unit));
        }
    }
    check_command(s)
}

struct Graph<'a> {
    nodes: BTreeMap<&'a str, &'a Service>,
    listeners: BTreeMap<SocketAddr, &'a str>,
    edges: BTreeMap<&'a str, BTreeSet<&'a str>>,
}

impl<'a> Graph<'a> {
    fn build(services: &'a [Service]) -> Result<Self, String> {
        let mut graph = Self {
            nodes: BTreeMap::new(),
            listeners: BTreeMap::new(),
            edges: BTreeMap::new(),
        };
        let mut identities = BTreeSet::new();
        let mut directories = Vec::new();
        for service in services {
            validate_service(service)?;
            let id = service.unit.as_str();
            if graph.nodes.insert(id, service).is_some() || !identities.insert(&service.identity) {
                return Err(format!("{id} reuses a unit or identity"));
            }
            if let Some(dir) = service.state_directory.as_deref() {
                if directories
                    .iter()
                    .any(|other: &&Path| dir.starts_with(other) || other.starts_with(dir))
                {
                    return Err(format!("{id} overlaps private state"));
                }
                directories.push(dir);
            }
            if service
                .listen
                .is_some_and(|socket| graph.listeners.insert(socket, id).is_some())
            {
                return Err(format!("{id} reuses an endpoint"));
            }
        }
        for service in services {
            let from = service.unit.as_str();
            for to in service
                .requires
                .iter()
                .chain(&service.wants)
                .chain(&service.part_of)
            {
                graph.link(from, to)?;
            }
            for endpoint in &service.calls {
                let to = graph.resolve(from, *endpoint)?;
                graph.link(from, to)?;
            }
            if let Some(address) = service.key_server {
                let target = graph.resolve(from, address)?;
                if !graph
                    .nodes
                    .get(target)
                    .is_some_and(|s| s.role == Role::Signer)
                {
                    return Err(format!(
                        "{from} must use a separate signing service for keys"
                    ));
                }
                graph.link(from, target)?;
            }
        }
        Ok(graph)
    }

    fn resolve(&self, from: &str, endpoint: SocketAddr) -> Result<&'a str, String> {
        self.listeners
            .get(&endpoint)
            .copied()
            .ok_or_else(|| format!("{from} references an undeclared endpoint"))
    }

    fn link(&mut self, from: &'a str, to: &'a str) -> Result<(), String> {
        if from == to || !self.nodes.contains_key(to) {
            return Err(format!("{from} has an unresolved or self dependency"));
        }
        self.edges.entry(from).or_default().insert(to);
        Ok(())
    }

    fn check(&self) -> Result<(), String> {
        let mut reachable = BTreeSet::new();
        let mut next = Vec::new();
        for (&unit, service) in &self.nodes {
            if service.role.is_production() {
                next.push(unit);
            }
        }
        if next.is_empty() {
            return Err("layout has no production service".to_owned());
        }
        while let Some(unit) = next.pop() {
            if reachable.insert(unit) {
                if self
                    .nodes
                    .get(unit)
                    .is_some_and(|s| s.role == Role::Collector)
                {
                    return Err(format!("production depends on collector {unit}"));
                }
                if let Some(edges) = self.edges.get(unit) {
                    next.extend(edges.iter().copied());
                }
            }
        }
        Ok(())
    }
}

pub(super) fn check(args: &CheckServicesArgs) -> Result<String, String> {
    let raw = read_regular_file_bounded(&args.layout, 1_048_576, "1 MiB service layout limit")?;
    let layout: Layout = serde_json::from_str(&raw).map_err(|error| {
        format!(
            "invalid service layout at line {} column {}",
            error.line(),
            error.column()
        )
    })?;
    if layout.format != "norn-services/v1"
        || layout.services.is_empty()
        || layout.services.len() > 256
    {
        return Err("expected norn-services/v1 with 1 to 256 services".to_owned());
    }
    let declared = Graph::build(&layout.services)?;
    declared.check()?;
    if args.running {
        service_units::compare(
            &layout.services,
            crate::host_tools::unit_properties,
            service_units::running_process,
        )?;
    }
    Ok(format!(
        "{}\n",
        serde_json::json!({
            "serviceCount": layout.services.len(),
            "checked": "declared-service-independence",
            "runningUnitsCompared": args.running
        })
    ))
}

#[cfg(test)]
pub(super) mod tests;
