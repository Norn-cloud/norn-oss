//! Repository tooling runs as typed JavaScript or compiled binaries.
use crate::workspace_files::Entry;
use crate::{Violation, violation};
use std::io::{ErrorKind, Read};
use std::path::Path;

fn forbidden(path: &str) -> bool {
    let ext = Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "py" => !path.starts_with("sdks/python/"),
        "sh" | "bash" | "zsh" | "ksh" | "fish" | "pyw" => true,
        _ => false,
    }
}

fn approved(header: &[u8]) -> bool {
    let line = header.split(|b| *b == b'\n').next().unwrap_or_default();
    !line.starts_with(b"#!") || matches!(line, b"#!/usr/bin/env bun" | b"#!/usr/bin/env node")
}

fn rejected(root: &Path, entry: &Entry) -> Result<bool, std::io::Error> {
    let file = entry.path.as_str();
    let path = root.join(file);
    if forbidden(file) {
        return path.try_exists();
    }
    if file.starts_with("sdks/python/")
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("py"))
    {
        return Ok(false);
    }
    if entry.index_mode.as_deref() == Some("100644")
        && path.extension().is_some()
        && !file.starts_with("scripts/")
    {
        return Ok(false);
    }
    if !path.symlink_metadata()?.is_file() {
        return Ok(false);
    }
    let mut header = Vec::new();
    std::fs::File::open(path)?
        .take(128)
        .read_to_end(&mut header)?;
    Ok(!approved(&header))
}

pub(crate) fn check(root: &Path, files: &[Entry]) -> Result<Vec<Violation>, String> {
    let mut findings = Vec::new();
    for entry in files {
        match rejected(root, entry) {
            Ok(true) => findings.push(violation(
                "script-not-allowed",
                format!(
                    "{}: use typed TypeScript on Bun or compiled Rust for repository tooling",
                    entry.path
                ),
            )),
            Ok(false) => (),
            Err(err) if err.kind() == ErrorKind::NotFound => (),
            Err(err) => return Err(format!("read {}: {err}", entry.path)),
        }
    }
    Ok(findings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hegel::{Database, Hegel, Settings, generators as gs};
    #[test]
    fn enforces_allowlist_script_paths_and_shell_hygiene() {
        Hegel::new(|tc| {
            let stem = tc.draw(gs::from_regex("[a-z]{1,12}"));
            for prefix in ["scripts/", "sdks/python/", ""] {
                for extension in [
                    "sh", "bash", "zsh", "SH", "ksh", "pyw", "fish", "py", "ts", "rs",
                ] {
                    let denied = match extension {
                        "ts" | "rs" => false,
                        "py" => prefix != "sdks/python/",
                        _ => true,
                    };
                    assert_eq!(forbidden(&format!("{prefix}{stem}.{extension}")), denied);
                }
            }
            for interpreter in [
                "python",
                "python3",
                "python3.14",
                "sh",
                "bash",
                "sh -eu",
                "env -S python3",
            ] {
                for dir in ["/bin/", "/usr/bin/env ", "/usr/local/bin/"] {
                    assert!(!approved(
                        format!("#!{dir}{interpreter}\n{stem}").as_bytes()
                    ));
                }
            }
            for interpreter in ["bun", "node"] {
                assert!(approved(
                    format!("#!/usr/bin/env {interpreter}\n{stem}").as_bytes()
                ));
            }
        })
        .settings(Settings::new().test_cases(16).database(Database::Disabled))
        .run();
    }
}
