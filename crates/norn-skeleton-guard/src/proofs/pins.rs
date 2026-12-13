use std::path::Path;

use super::units::{SPOCK_DIGEST, SPOCK_RELEASE, VERUS_DIGEST, VERUS_VERSION};
use crate::workspace_policy::read;
use crate::{Violation, violation};

pub(crate) const GUARD: &str = "proof-pins";
const WORKFLOW: &str = ".github/workflows/ci.yml";

pub(crate) fn check(root: &Path) -> Result<Vec<Violation>, String> {
    let docs = yaml_rust2::YamlLoader::load_from_str(&read(&root.join(WORKFLOW))?)
        .map_err(|err| format!("{WORKFLOW}: {err}"))?;
    let jobs = docs.first().map(|doc| &doc["jobs"]);
    let spock = format!("releases/download/{SPOCK_RELEASE}/");
    let required: [(&str, [&str; 3]); 2] = [
        ("verus", [VERUS_VERSION, VERUS_DIGEST, "prove --verus"]),
        ("spock", [spock.as_str(), SPOCK_DIGEST, "prove --spock"]),
    ];
    let mut findings = Vec::new();
    for (job, needles) in required {
        let runs: Vec<&str> = jobs
            .and_then(|jobs| jobs[job]["steps"].as_vec())
            .map(|steps| {
                steps
                    .iter()
                    .filter_map(|step| step["run"].as_str())
                    .collect()
            })
            .unwrap_or_default();
        for needle in needles {
            if !runs.iter().any(|run| run.contains(needle)) {
                findings.push(violation(
                    GUARD,
                    format!("{WORKFLOW}: jobs.{job} must use the typed proof pin `{needle}`"),
                ));
            }
        }
    }
    Ok(findings)
}
