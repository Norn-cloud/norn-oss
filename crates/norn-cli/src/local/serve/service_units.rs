use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use super::service_plan::Service;

const SELECT: &[&str] = &[
    "Id",
    "Names",
    "LoadState",
    "ActiveState",
    "SubState",
    "NeedDaemonReload",
    "MainPID",
    "User",
    "DynamicUser",
    "StateDirectory",
    "StateDirectoryMode",
    "ExecStartEx",
    "Type",
    "NotifyAccess",
    "Restart",
    "Wants",
    "After",
    "Requires",
    "Requisite",
    "PartOf",
    "StopPropagatedFrom",
    "PropagatesStopTo",
    "BindsTo",
    "Upholds",
    "Conflicts",
    "TriggeredBy",
    "Triggers",
    "OnSuccess",
    "OnFailure",
    "PropagatesReloadTo",
    "ReloadPropagatedFrom",
    "NoNewPrivileges",
    "PrivateTmp",
    "ProtectSystem",
    "ProtectHome",
    "ActiveEnterTimestampMonotonic",
    "PrivateNetwork",
    "WorkingDirectory",
    "RootDirectory",
    "RootImage",
    "ReadWritePaths",
    "BindPaths",
    "Environment",
    "PassEnvironment",
    "UnsetEnvironment",
];

const EXTRA: &[&str] = &[
    "EnvironmentFiles",
    "ExecCondition",
    "ExecStartPre",
    "ExecStartPost",
    "ExecStop",
    "ExecStopPost",
    "ExecReload",
];

/// Units systemd adds to every system service. Any other unit outside the layout is refused.
const STANDARD: &[&str] = &[
    "system.slice",
    "sysinit.target",
    "basic.target",
    "shutdown.target",
];

fn is_standard(name: &str) -> bool {
    STANDARD.contains(&name) || name.ends_with(".mount")
}

/// What the kernel reports about a main process, next to the program its unit names.
#[derive(Clone)]
pub(super) struct Process {
    arguments: String,
    executable: PathBuf,
    program: PathBuf,
    started: u64,
}

/// The start time is field 22. The name in field 2 may contain spaces and brackets.
fn start_time(stat: &str) -> Option<u64> {
    let (_, fields) = stat.rsplit_once(')')?;
    fields.split_ascii_whitespace().nth(19)?.parse().ok()
}

pub(super) fn running_process(pid: u32, program: &str) -> Result<Process, &'static str> {
    let read = |name: &str| {
        crate::cell::read_regular_file_bounded(
            Path::new(&format!("/proc/{pid}/{name}")),
            1_048_576,
            "1 MiB process limit",
        )
        .map_err(|_error| "main process unavailable")
    };
    Ok(Process {
        arguments: read("cmdline")?,
        executable: std::fs::read_link(format!("/proc/{pid}/exe"))
            .map_err(|_error| "main process unavailable")?,
        program: std::fs::canonicalize(program).map_err(|_error| "program unavailable")?,
        started: start_time(&read("stat")?).ok_or("unrecognized process state")?,
    })
}

struct EffectiveUnit<'a> {
    values: BTreeMap<&'a str, &'a str>,
}

impl<'a> EffectiveUnit<'a> {
    fn parse(text: &'a str) -> Result<Self, &'static str> {
        let mut values = BTreeMap::new();
        for row in text.lines() {
            let (k, v) = row.split_once('=').ok_or("malformed properties")?;
            if !SELECT.contains(&k) || values.insert(k, v).is_some() {
                return Err("unrecognized or duplicate property");
            }
        }
        if values.len() != SELECT.len() {
            return Err("missing systemd properties");
        }
        Ok(Self { values })
    }

    fn get(&self, key: &str) -> Result<&str, &'static str> {
        self.values.get(key).copied().ok_or("missing property")
    }

    /// Returns the start time of the main process, so a second pass notices a replaced one.
    fn match_settings(
        &self,
        s: &Service,
        process: &impl Fn(u32, &str) -> Result<Process, &'static str>,
    ) -> Result<u64, &'static str> {
        let state = s
            .state_directory
            .as_deref()
            .and_then(std::path::Path::to_str)
            .unwrap_or_default();
        for (key, value) in [
            ("Id", s.unit.as_str()),
            ("Names", s.unit.as_str()),
            ("User", s.identity.as_str()),
            ("DynamicUser", if s.dynamic_user { "yes" } else { "no" }),
            ("StateDirectory", state),
            (
                "PrivateNetwork",
                if s.private_network { "yes" } else { "no" },
            ),
            (
                "WorkingDirectory",
                s.working_directory.as_deref().unwrap_or_default(),
            ),
            ("RootDirectory", ""),
            ("RootImage", ""),
            ("ReadWritePaths", ""),
            ("BindPaths", ""),
            ("PassEnvironment", ""),
            ("UnsetEnvironment", ""),
            ("Restart", s.restart.as_str()),
            ("LoadState", "loaded"),
            ("ActiveState", "active"),
            ("SubState", "running"),
            ("NeedDaemonReload", "no"),
            ("NoNewPrivileges", "yes"),
            ("PrivateTmp", "yes"),
            ("ProtectSystem", "strict"),
            ("ProtectHome", "yes"),
        ] {
            if self.get(key)? != value {
                return Err(key);
            }
        }
        let environment = self.get("Environment")?;
        let expected = s.environment_sha256.as_deref();
        if let Some(digest) = expected {
            if norn_api::uploads::sha256_hex(environment.as_bytes()) != digest {
                return Err("Environment");
            }
        } else if !environment.is_empty() {
            return Err("undeclared environment");
        }
        if !state.is_empty() && self.get("StateDirectoryMode")? != "0700" {
            return Err("private state mode");
        }
        match self.get("Type")? {
            "simple" | "exec" => {}
            "notify" if self.get("NotifyAccess")? == "main" => {}
            _ => return Err("Type"),
        }
        let main_pid = self
            .get("MainPID")?
            .parse::<u32>()
            .map_err(|_error| "invalid MainPID")?;
        if main_pid == 0 {
            return Err("no main process");
        }
        let command = self.get("ExecStartEx")?;
        let (prefix, rest) = command
            .split_once(" ; argv[]=")
            .ok_or("unrecognized service command")?;
        let (argv, state) = rest
            .split_once(" ; ")
            .ok_or("unrecognized service command")?;
        if command.matches(" ; argv[]=").count() != 1
            || prefix.strip_prefix("{ path=") != s.command.first().map(String::as_str)
            || argv != s.command.join(" ")
        {
            return Err("loaded command drift");
        }
        if !state.starts_with("flags= ; ") {
            return Err("privileged or altered start command");
        }
        let program = s.command.first().ok_or("no program")?;
        let actual = process(main_pid, program)?;
        if actual.executable != actual.program
            || actual.executable.to_string_lossy().ends_with(" (deleted)")
        {
            return Err("running program drift");
        }
        if actual
            .arguments
            .as_bytes()
            .strip_suffix(&[0])
            .is_none_or(|bytes| {
                bytes
                    .split(|c| *c == 0)
                    .ne(s.command.iter().map(String::as_bytes))
            })
        {
            return Err("running command drift");
        }
        Ok(actual.started)
    }

    fn check_edges(&self, service: &Service, units: &BTreeSet<&str>) -> Result<(), &'static str> {
        for (property, declared) in [
            ("PartOf", &service.part_of),
            ("Requires", &service.requires),
            ("Wants", &service.wants),
        ] {
            let effective = self
                .get(property)?
                .split_ascii_whitespace()
                .filter(|name| !is_standard(name))
                .collect::<BTreeSet<_>>();
            if declared.len() != effective.len()
                || declared.iter().map(String::as_str).collect::<BTreeSet<_>>() != effective
            {
                return Err(property);
            }
        }
        for property in [
            "Requisite",
            "BindsTo",
            "StopPropagatedFrom",
            "ReloadPropagatedFrom",
            "Upholds",
            "Conflicts",
            "TriggeredBy",
            "Triggers",
            "OnSuccess",
            "OnFailure",
            "PropagatesStopTo",
            "PropagatesReloadTo",
        ] {
            if self
                .get(property)?
                .split_ascii_whitespace()
                .any(|name| !is_standard(name))
            {
                return Err(property);
            }
        }
        for name in self
            .get("After")?
            .split_ascii_whitespace()
            .filter(|name| units.contains(name))
        {
            if !service
                .requires
                .iter()
                .chain(&service.wants)
                .chain(&service.part_of)
                .any(|unit| unit == name)
            {
                return Err("After");
            }
        }
        Ok(())
    }
}

pub(super) fn compare(
    services: &[Service],
    properties: impl Fn(&str, &[&str]) -> Result<String, String>,
    process: impl Fn(u32, &str) -> Result<Process, &'static str>,
) -> Result<(), String> {
    let units = services
        .iter()
        .map(|s| s.unit.as_str())
        .collect::<BTreeSet<_>>();
    let fields = [SELECT, EXTRA].concat();
    let sample = |service: &Service| -> Result<(String, u64), String> {
        let text = properties(&service.unit, &fields)?;
        let observed = EffectiveUnit::parse(&text)
            .map_err(|problem| format!("{}: {problem}", service.unit))?;
        let started = observed
            .match_settings(service, &process)
            .and_then(|started| observed.check_edges(service, &units).map(|()| started))
            .map_err(|problem| format!("{}: {problem}", service.unit))?;
        Ok((text, started))
    };
    let stamps = services.iter().map(sample).collect::<Result<Vec<_>, _>>()?;
    for (service, old) in services.iter().zip(stamps) {
        if sample(service)? != old {
            return Err(format!("{} changed during comparison", service.unit));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
