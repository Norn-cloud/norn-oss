//! SKELETON.md public API boundary gate (replaces `scripts/public-api-boundary.sh`).
//!
//! No `zen-*` type may appear in the public API of `norn-expr` or `norn-decisions`;
//! any external `pub use` in these crates also fails.

use std::io::{self, Write};
use std::path::Path;
use std::process::Command;

use regex::Regex;

const DEFAULT_TOOLCHAIN: &str = "nightly-2026-08-18";
const CRATES: [&str; 2] = ["norn-expr", "norn-decisions"];

/// Returns the offending lines in `cargo public-api --simplified` output.
pub fn find_violations(api: &str) -> Result<Vec<&str>, String> {
    let re = Regex::new(r"(^|[^A-Za-z0-9_])zen_[A-Za-z0-9_]*::|^pub use ")
        .map_err(|err| err.to_string())?;
    Ok(api.lines().filter(|line| re.is_match(line)).collect())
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

/// Runs `norn-guard public-api-boundary [--toolchain NAME]`.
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

#[cfg(test)]
mod tests {
    use super::find_violations;

    #[test]
    fn detects_zen_types_and_external_reexports() {
        let cases: [(&str, &[&str]); 2] = [
            (
                "pub mod norn_expr\npub fn norn_expr::eval(x: my_zen_types::V)\n",
                &[],
            ),
            (
                "pub fn norn_expr::bad(v: zen_types::Variable)\npub use other::Thing\n",
                &[
                    "pub fn norn_expr::bad(v: zen_types::Variable)",
                    "pub use other::Thing",
                ],
            ),
        ];
        for (api, expected) in cases {
            assert_eq!(find_violations(api).as_deref(), Ok(expected));
        }
    }
}
