//! Offline comparison of authorized evidence using the shared checker ABI.
use norn_ir::completeness::{ClientReport, ParityVerdict, Report, Verdict};
use std::path::Path;

fn supported(report: &Report) -> bool {
    let mut witnessed = false;
    for finding in &report.findings {
        match finding.verdict {
            Verdict::Satisfied => witnessed = true,
            Verdict::NotTriggered | Verdict::Excluded => {}
            Verdict::MissingEvidence | Verdict::ProvenAbsence | Verdict::Counterexample => {
                return false;
            }
        }
    }
    witnessed
}

pub(super) fn execute(path: &Path, clients: bool) -> Result<(String, bool), String> {
    let raw = crate::cell::read_regular_file_bounded(
        path,
        crate::MAX_TREE_BYTES,
        "64 MiB evidence limit",
    )?;
    norn_ir::canonical::parse_json(&raw).map_err(|error| error.to_string())?;
    if clients {
        let json = norn_checker_wasm::compare_clients_json(&raw)?;
        let result: ClientReport =
            serde_json::from_str(&json).map_err(|error| error.to_string())?;
        let matched = result
            .clients
            .iter()
            .all(|client| client.verdict == ParityVerdict::Match);
        Ok((json, matched && supported(&result.reference)))
    } else {
        let json = norn_checker_wasm::compare_completeness_json(&raw)?;
        let report = serde_json::from_str(&json).map_err(|error| error.to_string())?;
        Ok((json, supported(&report)))
    }
}
