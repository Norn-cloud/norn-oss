use std::path::Path;

use regex::Regex;

use crate::workspace_files::{Entry, source};
use crate::{Violation, violation};

mod backlog;

const BACKLOG: &str = "typed_inputs/backlog.rs";
const GUARD: &str = "typed-inputs";

pub(crate) fn first_party(path: &str) -> bool {
    !path.starts_with("vendor/")
        && !path.starts_with("third_party/")
        && !path.split('/').any(|dir| dir == "node_modules")
}

fn permitted(path: &str, target: &str) -> bool {
    let name = target.rsplit('/').next().unwrap_or(target);
    matches!(
        name,
        "Cargo.toml"
            | "rust-toolchain.toml"
            | "boundary.toml"
            | "clippy.toml"
            | "rustfmt.toml"
            | "deny.toml"
            | "nextest.toml"
    ) || target.ends_with(".cargo/config.toml")
        || matches!(
            (path, target),
            (
                "crates/norn-cli/src/local/mount.rs" | "crates/norn-api/src/nornfs.rs",
                "SKILL.md"
            ) | (
                "tools/norn-ts/test/runnable-docs.test.ts",
                "docs/authoring/runnable/README.md"
            ) | (
                "tools/norn-ts/test/init.test.ts",
                "../../docs/authoring/agent-handbook.md"
            )
        )
}

struct Reads {
    literal: Regex,
    call: Regex,
    binding: Regex,
    shell: Regex,
}

impl Reads {
    fn new() -> Result<Self, String> {
        let regex = |s| Regex::new(s).map_err(|err| err.to_string());
        Ok(Self {
            literal: regex(r#"(?i)["'`]([^"'`\n]*\.(?:md|toml))["'`]"#)?,
            call: regex(
                r"\b(?:include_str!|include_bytes!|read_to_string|read|readFileSync|readFile|readTextFile|readTextFileSync|open|file|load|manifest|read_text|read_bytes)\s*\(",
            )?,
            shell: regex(
                r#"(?m)^[ \t]*(?:cat|source|grep|rg|awk|sed|head|tail)\s+[^\n;|]*?["']?([\w./-]+\.(?:toml|md))\b"#,
            )?,
            binding: regex(
                r"(?m)(?:let|const|static|var)\s+(?:mut\s+)?(\w+)[^;=\n]*=|^\s*(\w+)\s*=",
            )?,
        })
    }

    fn input(&self, before: &str, after: &str, target: &str) -> bool {
        if before.trim_end().ends_with(".ok_or(")
            || after
                .trim_start_matches([')', ' '])
                .starts_with(".write_text(")
        {
            return false;
        }
        let prefix = before.rsplit([';', '{', '}']).next().unwrap_or_default();
        let suffix = after.split(';').next().unwrap_or_default();
        if self.call.find_iter(prefix).any(|call| {
            let args = prefix.get(call.end()..).unwrap_or_default();
            args.chars()
                .try_fold(0usize, |depth, ch| match ch {
                    '(' => Some(depth.saturating_add(1)),
                    ')' => depth.checked_sub(1),
                    _ => Some(depth),
                })
                .is_some()
        }) || suffix
            .trim_start_matches([')', ' ', '\n'])
            .starts_with(".read_")
            || prefix.contains("for manifest in [") && suffix.contains("read(&root.join(manifest)")
        {
            return true;
        }
        let Some(name) = self
            .binding
            .captures_iter(prefix)
            .last()
            .and_then(|caps| caps.get(1).or_else(|| caps.get(2)))
        else {
            return false;
        };
        if Path::new(target)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
            && prefix.trim_end().ends_with("&str =")
        {
            return true;
        }
        self.call.find_iter(after).any(|call| {
            after
                .get(call.end()..)
                .and_then(|s| s.split([';', '\n']).next())
                .is_some_and(|args| {
                    args.split(|c: char| !c.is_alphanumeric() && c != '_')
                        .any(|arg| arg == name.as_str())
                })
        })
    }
}

pub(crate) fn check(
    root: &Path,
    base: Option<&str>,
    entries: &[Entry],
) -> Result<Vec<Violation>, String> {
    crate::baseline_shrink::frozen_lines(root, base, BACKLOG)?;
    let reads = Reads::new()?;
    let mut remaining = backlog::READS.to_vec();
    let mut findings = Vec::new();
    for entry in entries {
        let path = entry.path.as_str();
        if !first_party(path)
            || !matches!(
                path.rsplit('.').next(),
                Some(
                    "rs" | "ts"
                        | "tsx"
                        | "js"
                        | "jsx"
                        | "mjs"
                        | "cjs"
                        | "mts"
                        | "cts"
                        | "py"
                        | "sh"
                )
            )
        {
            continue;
        }
        let Some(text) = source(root, path)? else {
            continue;
        };
        if !text.contains('.') {
            continue;
        }
        if path.rsplit('.').next() == Some("sh") {
            for target in reads
                .shell
                .captures_iter(&text)
                .filter_map(|caps| caps.get(1))
            {
                if !permitted(path, target.as_str()) {
                    findings.push(violation(
                        GUARD,
                        format!("{path}: move {} to typed code", target.as_str()),
                    ));
                }
            }
        }
        for caps in reads.literal.captures_iter(&text) {
            let (Some(full), Some(target)) = (caps.get(0), caps.get(1)) else {
                continue;
            };
            let target = target.as_str();
            let before = text.get(..full.start()).unwrap_or_default();
            let after = text.get(full.end()..).unwrap_or_default();
            if !permitted(path, target) && reads.input(before, after, target) {
                if let Some(pos) = remaining
                    .iter()
                    .position(|&(file, input)| file == path && input == target)
                {
                    remaining.swap_remove(pos);
                    continue;
                }
                findings.push(violation(
                    GUARD,
                    format!(
                        "{path}:{}: move {target} to typed code",
                        before.lines().count()
                    ),
                ));
            }
        }
    }
    if root
        .join("crates/norn-skeleton-guard/src")
        .join(BACKLOG)
        .is_file()
    {
        for (path, target) in remaining {
            findings.push(violation(
                GUARD,
                format!("{path}: remove stale exception for {target}"),
            ));
        }
    }
    Ok(findings)
}
