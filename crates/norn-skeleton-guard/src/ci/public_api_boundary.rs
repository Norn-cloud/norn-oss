#![doc = " Public API boundary checks for the expression engine."]
#![doc = ""]
#![doc = " No `zen-*` type may appear in the public API of `norn-expr`;"]
#![doc = " any external `pub use` in these crates also fails."]

use std::io::{self, Write};
use std::path::Path;
use std::process::Command;

const DEFAULT_TOOLCHAIN: &str = "nightly-2026-08-18";
const CRATES: [&str; 1] = ["norn-expr"];

fn is_ident(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn exposes_zen(line: &str) -> bool {
    if line.starts_with("pub use ") && !line.starts_with("pub use norn_") {
        return true;
    }
    let bytes = line.as_bytes();
    let mut offset = 0;
    while let Some(pos) = line.get(offset..).and_then(|s| s.find("zen_")) {
        let start = offset.saturating_add(pos);
        let prev_ok = start == 0
            || bytes
                .get(start.saturating_sub(1))
                .is_none_or(|&b| !is_ident(b));
        if prev_ok {
            let mut end = start.saturating_add(4);
            while bytes.get(end).is_some_and(|&b| is_ident(b)) {
                end = end.saturating_add(1);
            }
            if line.get(end..).is_some_and(|tail| tail.starts_with("::")) {
                return true;
            }
        }
        offset = start.saturating_add(4);
    }
    false
}

#[doc = " Returns the offending lines in `cargo public-api --simplified` output."]
pub fn find_violations(api: &str) -> Result<Vec<&str>, String> {
    Ok(api.lines().filter(|line| exposes_zen(line)).collect())
}

#[expect(
    clippy::disallowed_methods,
    reason = "runs cargo +<toolchain> public-api to inspect simplified crate API"
)]
fn run_public_api(root: &Path, toolchain: &str, krate: &str) -> Result<String, String> {
    let plus_toolchain = format!("+{toolchain}");
    let out = Command::new("cargo")
        .current_dir(root)
        .args([&plus_toolchain, "public-api", "-p", krate, "--simplified"])
        .output()
        .map_err(|err| format!("run cargo {plus_toolchain} public-api -p {krate}: {err}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "cargo {plus_toolchain} public-api -p {krate} failed: {}",
            stderr.trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[doc = " Runs `norn-gate public-api-boundary [--toolchain NAME]`."]
pub fn run(root: &Path, toolchain: Option<&str>) -> Result<bool, String> {
    let toolchain = toolchain.unwrap_or(DEFAULT_TOOLCHAIN);
    let mut stdout = io::stdout().lock();
    let mut ok = true;
    for krate in CRATES {
        let api = run_public_api(root, toolchain, krate)?;
        let bad = find_violations(&api)?;
        if bad.is_empty() {
            let count = api.lines().count();
            writeln!(stdout, "{krate}: public API is Norn-owned ({count} items)")
                .map_err(|err| format!("output error: {err}"))?;
        } else {
            writeln!(
                stdout,
                "::error::{krate} public API exposes zen-* or external re-exports:\n{}",
                bad.join("\n")
            )
            .map_err(|err| format!("output error: {err}"))?;
            ok = false;
        }
    }
    Ok(ok)
}
