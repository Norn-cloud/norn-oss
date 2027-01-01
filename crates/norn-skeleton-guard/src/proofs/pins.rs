use std::path::Path;

use super::units::{SPOCK_DIGEST, SPOCK_RELEASE, VERUS_DIGEST, VERUS_VERSION};
use crate::workspace_policy::read;
use crate::{Violation, violation};

pub(crate) const GUARD: &str = "proof-pins";
const WORKFLOW: &str = ".github/workflows/ci.yml";

fn job_section(workflow: &str, job: &str) -> String {
    let header = format!("  {job}:");
    let mut in_job = false;
    let mut out = String::new();
    for line in workflow.lines() {
        if !in_job {
            if line.trim_end() == header {
                in_job = true;
            }
            continue;
        }
        if !line.is_empty()
            && !line.starts_with("   ")
            && !line.starts_with("  #")
            && line.starts_with("  ")
        {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

pub(crate) fn check(root: &Path) -> Result<Vec<Violation>, String> {
    let text = read(&root.join(WORKFLOW))?;
    let spock = format!("releases/download/{SPOCK_RELEASE}/");
    let required: [(&str, [&str; 3]); 3] = [
        (
            "proofs",
            [
                "4.34.1",
                "47bf4bbd78f70c2e9670598ab7124d92b6efb7330ff33e5fbb4030f6fd72e4e4",
                "verification/assurance/check.sh",
            ],
        ),
        ("proofs", [VERUS_VERSION, VERUS_DIGEST, "prove --verus"]),
        ("proofs", [spock.as_str(), SPOCK_DIGEST, "prove --spock"]),
    ];
    let mut findings = Vec::new();
    for (job, command) in [
        ("assurance", "verification/engine/report.py"),
        ("proofs", "norn-gate prove --controls --json"),
        ("proofs", "prove --verus --bind --json"),
        ("proofs", "prove --spock --bind --json"),
        (
            "runtime_controls",
            "python3 -B verification/engine/controls.py",
        ),
    ] {
        if !job_section(&text, job).contains(command) {
            findings.push(violation(
                GUARD,
                format!("{WORKFLOW}: missing {command} in {job}"),
            ));
        }
    }
    for (job, needles) in required {
        let section = job_section(&text, job);
        for needle in needles {
            if !section.contains(needle) {
                findings.push(violation(
                    GUARD,
                    format!("{WORKFLOW}: jobs.{job} must use the typed proof pin `{needle}`"),
                ));
            }
        }
    }
    Ok(findings)
}
