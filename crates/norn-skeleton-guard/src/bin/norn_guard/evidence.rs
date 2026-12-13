//! Replay selected evidence on a build host. A successful process without
//! corresponding proof results is insufficient.
use super::local::BuildTool;
use std::io::{self, Write};
use std::path::Path;

#[derive(Clone, Copy)]
pub(super) enum Mode {
    Prove,
}

impl Mode {
    pub(super) const fn name(self) -> &'static str {
        match self {
            Self::Prove => "prove",
        }
    }
}

pub(super) fn run(root: &Path, mode: Mode) -> Result<bool, String> {
    let mut args = super::CheckArgs {
        no_cargo: true,
        only: Some("verus-manifest".to_owned()),
        ..super::CheckArgs::default()
    };
    args.workspace.root = Some(root.to_owned());
    if !super::run(super::Cli {
        config: None,
        command: super::CliCommand::Check(args),
    })? {
        return Ok(false);
    }
    match mode {
        Mode::Prove => prove(root),
    }
}

fn capture(root: &Path, args: &[&str]) -> Result<String, String> {
    let tool = BuildTool::Verus;
    let name = tool.name();
    let output = tool
        .command()
        .current_dir(root)
        .args(args)
        .output()
        .map_err(|error| format!("{name} unavailable: {error}"))?;
    io::stderr()
        .write_all(&output.stderr)
        .map_err(|e| e.to_string())?;
    io::stdout()
        .write_all(&output.stdout)
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(format!("{name} failed with {}", output.status));
    }
    let mut text = String::from_utf8(output.stdout).map_err(|e| e.to_string())?;
    text.push('\n');
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    Ok(text)
}

fn prove(root: &Path) -> Result<bool, String> {
    #[derive(serde::Deserialize)]
    struct Inventory {
        modules: Vec<String>,
    }
    let raw = std::fs::read(root.join("crates/norn-skeleton-guard/verus-manifest.json"))
        .map_err(|e| e.to_string())?;
    let inventory: Inventory = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    let version = capture(root, &["--version"])?;
    if !version
        .lines()
        .any(|line| line.trim() == "Version: 0.2026.11.22.1ce6a59")
    {
        return Err("expected the CI Verus release".to_owned());
    }
    for module in &inventory.modules {
        writeln!(io::stderr().lock(), "Implementation contract {module}")
            .map_err(|e| e.to_string())?;
        let result = capture(
            root,
            &[
                "--crate-type=lib",
                "--edition=2024",
                "--no-cheating",
                "--num-threads",
                "1",
                "-Zcrate-attr=verus::untrusted",
                module,
            ],
        )?;
        if !proof_passed(&result) {
            return Err(format!("missing or ambiguous proof results for {module}"));
        }
    }
    Ok(!inventory.modules.is_empty())
}

fn proof_passed(result: &str) -> bool {
    let mut summaries = result
        .lines()
        .filter_map(|line| line.strip_prefix("verification results:: "));
    let count = summaries
        .next()
        .and_then(|line| line.strip_suffix(" verified, 0 errors"))
        .and_then(|count| count.parse::<u64>().ok());
    matches!(count, Some(1..)) && summaries.next().is_none()
}
