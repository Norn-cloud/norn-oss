//! Script path freeze and mechanical Bash safety checks.

use std::collections::BTreeSet;
use std::io::ErrorKind;
use std::path::Path;

use crate::baseline_shrink::{git, scripts};
use crate::workspace_policy::read;
use crate::{Violation, violation};

pub(crate) const ALLOWLIST: &str = "crates/norn-skeleton-guard/script-allowlist.json";

pub(crate) fn script_path(path: &str) -> bool {
    !path.starts_with("sdks/python/") && matches!(extension(path), Some("sh" | "py"))
}

fn extension(path: &str) -> Option<&str> {
    path.rsplit_once('.').map(|(_, suffix)| suffix)
}

fn path_findings(present: &BTreeSet<String>, allowed: &BTreeSet<String>) -> Vec<Violation> {
    present
        .difference(allowed)
        .map(|path| violation("script-not-allowed", format!("{path}: new script")))
        .chain(allowed.difference(present).map(|path| {
            violation(
                "script-allowlist-stale",
                format!("{path}: remove this entry from the script allowlist"),
            )
        }))
        .collect()
}

pub(crate) fn check(root: &Path, allowlist: &Path) -> Result<Vec<Violation>, String> {
    let allowed = scripts(root, allowlist)?;
    let tracked = git(root, &["ls-files", "--stage", "-z", "--", "*.sh", "*.py"])?;
    let untracked = git(
        root,
        &[
            "ls-files",
            "--others",
            "--exclude-standard",
            "-z",
            "--",
            "*.sh",
            "*.py",
        ],
    )?;
    let mut present: BTreeSet<_> = untracked
        .split('\0')
        .filter(|file| script_path(file))
        .map(str::to_owned)
        .collect();
    let mut findings = Vec::new();
    for entry in tracked.split_terminator('\0') {
        let (index, file) = entry
            .split_once('\t')
            .ok_or_else(|| format!("invalid Git index entry: {entry:?}"))?;
        let path = root.join(file);
        let attributes = match std::fs::symlink_metadata(&path) {
            Ok(attributes) => attributes,
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(err) => return Err(format!("read {file}: {err}")),
        };
        if script_path(file) {
            present.insert(file.to_owned());
        }
        if extension(file) == Some("sh") {
            if attributes.is_file() {
                let executable = index.starts_with("100755 ");
                #[cfg(unix)]
                let executable = {
                    use std::os::unix::fs::PermissionsExt;
                    executable || attributes.permissions().mode() & 0o111 != 0
                };
                findings.extend(lint(file, &read(&path)?, executable));
            } else {
                findings.push(violation(
                    "script-dangerous-bash",
                    format!("{file}: tracked shell scripts must be regular files"),
                ));
            }
        }
    }
    findings.extend(path_findings(&present, &allowed));
    Ok(findings)
}

#[derive(Default, Eq, PartialEq)]
enum Quote {
    #[default]
    None,
    Single,
    Double,
}

impl Quote {
    fn scan(&mut self, line: &str) -> (String, bool, bool) {
        let mut code = String::new();
        let mut backticks = false;
        let mut continued = false;
        let mut chars = line.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '\'' if *self == Self::Single => *self = Self::None,
                _ if *self == Self::Single => (),
                '\'' if *self == Self::None => {
                    *self = Self::Single;
                    code.push(' ');
                }
                '"' => {
                    *self = if *self == Self::Double {
                        Self::None
                    } else {
                        Self::Double
                    };
                    code.push(' ');
                }
                '\\' => match chars.next() {
                    None => continued = true,
                    Some(escaped) if !matches!(escaped, '`' | '\'' | '"' | '#') => {
                        code.push(escaped);
                    }
                    Some(_) => code.push(' '),
                },
                '#' if *self == Self::None && (code.is_empty() || code.ends_with(is_separator)) => {
                    break;
                }
                '`' => {
                    backticks = true;
                    code.push(' ');
                }
                _ => code.push(ch),
            }
        }
        (code, backticks, continued)
    }
}

fn is_separator(ch: char) -> bool {
    ch.is_whitespace() || "|&;()<>".contains(ch)
}

fn command(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

fn dangerous(code: &str) -> Option<&'static str> {
    let words = code.split(is_separator).filter(|word| !word.is_empty());
    let mut previous = "";
    for word in words {
        match command(word) {
            "eval" => return Some("eval"),
            "sudo" => return Some("sudo"),
            _ => {}
        }
        if command(previous) == "chmod" && matches!(word, "777" | "a+rwx") {
            return Some("world-writable chmod");
        }
        previous = word;
    }
    for (from, to) in code.split('|').zip(code.split('|').skip(1)) {
        let left = from.rsplit([';', '&']).next().unwrap_or_default();
        let right = to.strip_prefix('&').unwrap_or(to);
        let downloader = left
            .split(is_separator)
            .any(|word| matches!(command(word), "curl" | "wget"));
        let shell = right
            .split(is_separator)
            .find(|word| !word.is_empty())
            .is_some_and(|word| matches!(command(word), "sh" | "bash"));
        if downloader && shell {
            return Some("download piped to shell");
        }
    }
    None
}

fn lint(path: &str, text: &str, executable: bool) -> Vec<Violation> {
    let shebang = text.lines().next().and_then(|line| line.strip_prefix("#!"));
    let posix_sh = shebang.and_then(|line| line.split_whitespace().next()) == Some("/bin/sh");
    let mut strict = false;
    let mut quote = Quote::default();
    let mut code = String::new();
    let mut findings = Vec::new();
    for (index, line) in text.lines().enumerate() {
        let unquoted = quote == Quote::None;
        let (part, backticks, escaped_newline) = quote.scan(line);
        code.push_str(&part);
        let continued = escaped_newline || code.trim_end().ends_with('|');
        if unquoted && quote == Quote::None && line.split_whitespace().next() == Some("set") {
            let command = code.split([';', '&']).next().unwrap_or_default();
            let words: Vec<_> = command.split_whitespace().collect();
            strict |= words == ["set", "-euo", "pipefail"] || (posix_sh && words == ["set", "-eu"]);
        }
        let pattern = if backticks {
            Some("backtick command substitution")
        } else if continued {
            None
        } else {
            dangerous(&code)
        };
        if let Some(pattern) = pattern {
            let line_number = index.saturating_add(1);
            findings.push(violation(
                "script-dangerous-bash",
                format!("{path}:{line_number}: {pattern}"),
            ));
        }
        if continued && !escaped_newline {
            code.push(' ');
        } else if !continued {
            code.clear();
        }
    }
    if executable && shebang.is_some() && !strict {
        let expected = if posix_sh {
            "set -eu"
        } else {
            "set -euo pipefail"
        };
        findings.push(violation(
            "script-strict-mode",
            format!("{path}: enable strict mode with {expected}"),
        ));
    }
    findings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_new_and_stale_paths() {
        let present = BTreeSet::from(["added.py".into(), "kept.sh".into()]);
        let allowed = BTreeSet::from(["gone.sh".into(), "kept.sh".into()]);
        let rules: Vec<_> = path_findings(&present, &allowed)
            .into_iter()
            .map(|v| v.rule)
            .collect();
        assert_eq!(rules, ["script-not-allowed", "script-allowlist-stale"]);
        assert!(!script_path("sdks/python/new.py"));
        assert!(script_path("sdks/python-other/new.py"));
    }

    #[test]
    fn checks_strict_mode_and_dangerous_shell() {
        for line in [
            "eval arg",
            "sudo cmd",
            "chmod 777 file",
            "chmod a+rwx file",
            "curl url |/bin/sh",
            "wget -qO- url | bash",
            "x=`whoami`",
        ] {
            assert_eq!(
                lint("test.sh", line, false).first().map(|v| v.rule),
                Some("script-dangerous-bash"),
                "{line}"
            );
        }
        for line in [
            "# sudo cmd",
            "echo 'x=`whoami`'",
            r"echo \`literal",
            "echo evaluate",
            "curl url || bash",
            "#!/bin/sh\nset -eu",
        ] {
            assert!(lint("test.sh", line, true).is_empty(), "{line}");
        }
        assert_eq!(
            lint("test.sh", "#!/bin/bash\nset -eu", true)
                .first()
                .map(|v| v.rule),
            Some("script-strict-mode")
        );
    }
}
