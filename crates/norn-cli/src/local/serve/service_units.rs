use std::collections::{BTreeMap, BTreeSet};
use std::process::Command;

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
    "ExecStart",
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
];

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

    fn match_settings(&self, s: &Service) -> Result<(), &'static str> {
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
        if !state.is_empty() && self.get("StateDirectoryMode")? != "0700" {
            return Err("private state mode");
        }
        let main_pid = self
            .get("MainPID")?
            .parse::<u32>()
            .map_err(|_error| "invalid MainPID")?;
        if main_pid == 0 {
            return Err("no main process");
        }
        let command = self.get("ExecStart")?;
        let (prefix, rest) = command
            .split_once(" ; argv[]=")
            .ok_or("unrecognized service command")?;
        let (argv, _) = rest
            .split_once(" ; ")
            .ok_or("unrecognized service command")?;
        if command.matches(" ; argv[]=").count() != 1
            || prefix.strip_prefix("{ path=") != s.command.first().map(String::as_str)
            || argv != s.command.join(" ")
        {
            return Err("loaded command drift");
        }
        let actual = std::fs::read(format!("/proc/{main_pid}/cmdline"))
            .map_err(|_error| "main process unavailable")?;
        if actual.strip_suffix(&[0]).is_none_or(|bytes| {
            bytes
                .split(|c| *c == 0)
                .ne(s.command.iter().map(String::as_bytes))
        }) {
            return Err("running command drift");
        }
        Ok(())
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
                .filter(|name| name.ends_with(".service"))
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
                .any(|name| name.ends_with(".service"))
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

fn systemctl(unit: &str, fields: &[&str]) -> Result<String, String> {
    let output = Command::new("systemctl")
        .args([
            "show",
            "--no-pager",
            "--all",
            "--property",
            &fields.join(","),
            "--",
            unit,
        ])
        .output()
        .map_err(|e| format!("systemctl show failed for {unit}: {e}"))?;
    if !output.status.success() {
        return Err(format!("could not read {unit}"));
    }
    String::from_utf8(output.stdout).map_err(|_error| format!("invalid properties for {unit}"))
}

pub(super) fn compare(services: &[Service]) -> Result<(), String> {
    let units = services
        .iter()
        .map(|s| s.unit.as_str())
        .collect::<BTreeSet<_>>();
    let mut stamps = Vec::new();
    for service in services {
        let text = systemctl(&service.unit, SELECT)?;
        let observed = EffectiveUnit::parse(&text)
            .map_err(|problem| format!("{}: {problem}", service.unit))?;
        observed
            .match_settings(service)
            .and_then(|()| observed.check_edges(service, &units))
            .map_err(|problem| format!("{}: {problem}", service.unit))?;
        stamps.push((&service.unit, text));
    }
    for (unit, old) in stamps {
        if systemctl(unit, SELECT)? != old {
            return Err(format!("{unit} changed during comparison"));
        }
    }
    Ok(())
}
