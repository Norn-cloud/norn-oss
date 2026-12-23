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
    "BindReadOnlyPaths",
    "TemporaryFileSystem",
    "MountImages",
    "ExtensionImages",
    "ExtensionDirectories",
    "Group",
    "SupplementaryGroups",
    "AmbientCapabilities",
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

const ADDED_BY_SYSTEMD: &[&str] = &[
    "system.slice",
    "sysinit.target",
    "basic.target",
    "shutdown.target",
];

fn is_standard(name: &str) -> bool {
    ADDED_BY_SYSTEMD.contains(&name)
        || Path::new(name)
            .extension()
            .is_some_and(|kind| kind == "mount")
}

type FileId = (u64, u64);

#[derive(Clone)]
pub(super) struct Process {
    arguments: String,
    executable: PathBuf,
    executable_file: FileId,
    as_root: bool,
    program: PathBuf,
    program_file: FileId,
    started: u64,
}

fn start_time(stat: &str) -> Option<u64> {
    let (_pid_and_name, fields_from_state) = stat.rsplit_once(')')?;
    fields_from_state
        .split_ascii_whitespace()
        .nth(19)?
        .parse()
        .ok()
}

#[cfg(unix)]
fn file_id(path: &Path) -> std::io::Result<FileId> {
    use std::os::unix::fs::MetadataExt as _;
    std::fs::metadata(path).map(|file| (file.dev(), file.ino()))
}

#[cfg(not(unix))]
fn file_id(_path: &Path) -> std::io::Result<FileId> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(unix)]
fn privileged() -> bool {
    use std::os::unix::fs::MetadataExt as _;
    std::fs::metadata("/proc/self").is_ok_and(|own| own.uid() == 0)
}

#[cfg(not(unix))]
fn privileged() -> bool {
    false
}

fn unreadable_process(privileged: bool) -> &'static str {
    if privileged {
        "main process unavailable"
    } else {
        "needs root: can't read the running program"
    }
}

fn any_root_id(status: &str) -> Option<bool> {
    let ids = status.lines().find_map(|row| row.strip_prefix("Uid:"))?;
    let ids = ids
        .split_ascii_whitespace()
        .map(str::parse::<u32>)
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    (ids.len() == 4).then(|| ids.contains(&0))
}

fn mounts_over(property: &str, value: &str, programs: [&Path; 2]) -> Result<bool, &'static str> {
    if value.contains(['\\', '"', '\'']) {
        return Err("unrecognized mount setting");
    }
    if property.starts_with("Extension") {
        return Ok(!value.is_empty()
            && programs
                .iter()
                .any(|path| path.starts_with("/usr") || path.starts_with("/opt")));
    }
    for entry in value.split_ascii_whitespace() {
        let mut parts = entry.split(':');
        let source = parts.next().unwrap_or_default();
        let target = if property == "TemporaryFileSystem" {
            source
        } else {
            parts.next().unwrap_or(source)
        };
        let target = Path::new(target.trim_start_matches(['-', '+']));
        if !target.is_absolute() {
            return Err("unrecognized mount setting");
        }
        if programs.iter().any(|path| path.starts_with(target)) {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn running_process(pid: u32, program: &str) -> Result<Process, &'static str> {
    let read = |name: &str| {
        crate::cell::read_regular_file_bounded(
            Path::new(&format!("/proc/{pid}/{name}")),
            1_048_576,
            "1 MiB process limit",
        )
        .map_err(|_error| unreadable_process(privileged()))
    };
    let unreadable = |_error: std::io::Error| unreadable_process(privileged());
    let running = PathBuf::from(format!("/proc/{pid}/exe"));
    let program = std::fs::canonicalize(program).map_err(|_error| "program unavailable")?;
    Ok(Process {
        arguments: read("cmdline")?,
        executable: std::fs::read_link(&running).map_err(unreadable)?,
        executable_file: file_id(&running).map_err(unreadable)?,
        as_root: any_root_id(&read("status")?).ok_or("unrecognized process state")?,
        program_file: file_id(&program).map_err(|_error| "program unavailable")?,
        program,
        started: start_time(&read("stat")?).ok_or("unrecognized process state")?,
    })
}

struct EffectiveUnit<'a> {
    values: BTreeMap<&'a str, &'a str>,
}

impl<'a> EffectiveUnit<'a> {
    fn parse(text: &'a str) -> Result<Self, String> {
        let mut values = BTreeMap::new();
        for row in text.lines() {
            let (k, v) = row.split_once('=').ok_or("malformed properties")?;
            if !SELECT.contains(&k) || values.insert(k, v).is_some() {
                return Err("unrecognized or duplicate property".to_owned());
            }
        }
        if let Some(missing) = SELECT.iter().find(|name| !values.contains_key(*name)) {
            return Err(format!(
                "systemd does not report {missing}; systemd 251 or newer is required"
            ));
        }
        Ok(Self { values })
    }

    fn get(&self, key: &str) -> Result<&str, &'static str> {
        self.values.get(key).copied().ok_or("missing property")
    }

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
            ("SupplementaryGroups", ""),
            ("AmbientCapabilities", ""),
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
        if !["", s.identity.as_str()].contains(&self.get("Group")?) {
            return Err("Group");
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
            "notify-reload" => return Err("Type=notify-reload is not supported"),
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
        self.check_program(
            s,
            &process(main_pid, s.command.first().ok_or("no program")?)?,
        )
    }

    fn check_program(&self, s: &Service, actual: &Process) -> Result<u64, &'static str> {
        let program = s.command.first().ok_or("no program")?;
        for property in [
            "BindReadOnlyPaths",
            "TemporaryFileSystem",
            "MountImages",
            "ExtensionImages",
            "ExtensionDirectories",
        ] {
            let programs = [Path::new(program), actual.program.as_path()];
            if mounts_over(property, self.get(property)?, programs)? {
                return Err(property);
            }
        }
        if actual.as_root {
            return Err("main process has root user ids");
        }
        if actual.executable != actual.program
            || actual.executable_file != actual.program_file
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
