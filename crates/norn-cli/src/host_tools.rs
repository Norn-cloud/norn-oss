use std::io::Read as _;
use std::process::{Command, Stdio};

enum HostTool {
    PackGit,
    UnitProperties,
}

impl HostTool {
    fn command(self) -> Command {
        let path = match self {
            Self::PackGit => "git",
            Self::UnitProperties => "/usr/bin/systemctl",
        };
        #[expect(
            clippy::disallowed_methods,
            reason = "single CLI host boundary for pack git and read-only system unit properties"
        )]
        let mut command = Command::new(path);
        command.env_clear().env("LC_ALL", "C");
        command
    }
}

pub(crate) fn pack_git(_access: &crate::pack_lock::GitAccess) -> Command {
    HostTool::PackGit.command()
}

pub(crate) fn unit_properties(unit: &str, fields: &[&str]) -> Result<String, String> {
    const LIMIT: u64 = 1_048_576;
    let mut child = HostTool::UnitProperties
        .command()
        .args([
            "show",
            "--system",
            "--no-pager",
            "--no-ask-password",
            "--all",
            "--property",
            &fields.join(","),
            "--",
            unit,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("systemctl show failed for {unit}: {e}"))?;
    let mut text = String::new();
    let result = child
        .stdout
        .take()
        .map(|stream| stream.take(LIMIT + 1).read_to_string(&mut text));
    let status = child
        .wait()
        .map_err(|e| format!("waiting for systemctl show: {e}"))?;
    if !status.success()
        || !matches!(result, Some(Ok(n)) if u64::try_from(n).is_ok_and(|bytes| bytes <= LIMIT))
    {
        return Err(format!("could not read bounded properties for {unit}"));
    }
    Ok(text)
}
