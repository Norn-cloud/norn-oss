//! `norn check --lockfile <FILE> --write-lockfile <FILE>`: the data-path
//! lockfile gate (`#409`).
//!
//! An admitted check derives the candidate's canonical data-path lockfile.
//! With `--lockfile`, the candidate is compared against that independently
//! approved baseline and the check is refused on any widening, weakened guard
//! or law, new declassification, changed opaque edge or undecided comparison.
//! `--write-lockfile` emits the candidate lockfile to a path that is never the
//! approved baseline, so a check cannot approve its own widening.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::authoring::CommandOutput;

const MAX_LOCKFILE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub(crate) struct DataPathGate {
    baseline: Option<PathBuf>,
    write: Option<PathBuf>,
}

impl From<&crate::CheckProofArgs> for DataPathGate {
    fn from(args: &crate::CheckProofArgs) -> Self {
        Self {
            baseline: args.lockfile.clone(),
            write: args.write_lockfile.clone(),
        }
    }
}

impl DataPathGate {
    pub(crate) const fn is_active(&self) -> bool {
        self.baseline.is_some() || self.write.is_some()
    }

    /// Refuse a `--write-lockfile` target that is the approved baseline.
    pub(crate) fn validate(&self) -> Result<(), String> {
        if let (Some(baseline), Some(write)) = (&self.baseline, &self.write)
            && same_file(baseline, write)
        {
            return Err("--write-lockfile must not overwrite the approved --lockfile baseline; write the candidate to another path and approve it through review".to_owned());
        }
        Ok(())
    }

    /// Attach the lockfile summary and delta to an admitted report, refusing it
    /// when the delta requires review.
    pub(crate) fn apply(
        &self,
        output: CommandOutput,
        artifacts: &str,
        context: &str,
    ) -> CommandOutput {
        if !self.is_active() || output.exit_code != 0 || output.stdout.is_empty() {
            return output;
        }
        match self.gate(&output.stdout, artifacts, context) {
            Ok((report, true)) => CommandOutput::ok(report),
            Ok((report, false)) => CommandOutput::refused(report),
            Err(error) => CommandOutput::usage_or_io_error(&format!("data-path lockfile: {error}")),
        }
    }

    fn gate(&self, report: &str, artifacts: &str, context: &str) -> Result<(String, bool), String> {
        let mut report: Value = serde_json::from_str(report).map_err(|error| error.to_string())?;
        let lockfile = norn_checker_wasm::data_path_lock_json(artifacts, context)
            .map_err(|error| error.to_string())?;
        let candidate: Value =
            serde_json::from_str(&lockfile).map_err(|error| error.to_string())?;
        let mut summary = serde_json::json!({
            "format": candidate.get("format"),
            "digest": candidate.get("digest"),
            "paths": candidate.get("paths").and_then(Value::as_array).map_or(0, Vec::len),
        });
        let mut admitted = true;
        if let Some(path) = &self.baseline {
            let baseline = crate::cell::read_regular_file_bounded(
                path,
                MAX_LOCKFILE_BYTES,
                "16 MiB lockfile limit",
            )?;
            let delta = norn_checker_wasm::data_path_delta_json(&baseline, &lockfile)
                .map_err(|error| error.to_string())?;
            let delta: Value = serde_json::from_str(&delta).map_err(|error| error.to_string())?;
            if delta.get("requiresReview").and_then(Value::as_bool) != Some(false) {
                admitted = false;
                let added = delta
                    .get("diagnostics")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                crate::red_team::refuse_report(&mut report, added);
            }
            if let Some(object) = summary.as_object_mut() {
                object.insert("delta".to_owned(), delta);
            }
        }
        if let Some(path) = &self.write {
            crate::authoring::write_file_atomic(path, &format!("{lockfile}\n"))?;
            if let Some(object) = summary.as_object_mut() {
                object.insert(
                    "written".to_owned(),
                    Value::String(path.display().to_string()),
                );
            }
        }
        if let Some(object) = report.as_object_mut() {
            object.insert("dataPathLock".to_owned(), summary);
        }
        let encoded = serde_json::to_string(&report).map_err(|error| error.to_string())?;
        Ok((encoded, admitted))
    }
}

fn resolved(path: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(path).ok().or_else(|| {
        let parent = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        Some(std::fs::canonicalize(parent).ok()?.join(path.file_name()?))
    })
}

fn same_file(left: &Path, right: &Path) -> bool {
    left == right || matches!((resolved(left), resolved(right)), (Some(a), Some(b)) if a == b)
}

#[cfg(test)]
mod tests {
    use super::DataPathGate;
    use crate::authoring::CommandOutput as Out;
    use norn_testkit::hegel::generators as gs;

    #[test]
    fn gate_writes_once_then_refuses_widening_and_self_approval() {
        let text = include_str!("../../norn-checker/tests/fixtures/data_path_lock.json");
        let fixture: serde_json::Value = serde_json::from_str(text).unwrap();
        let cases = fixture["cases"].as_array().unwrap();
        let max_idx = cases.len().saturating_sub(1);
        crate::test_support::assert_hegel(17, |tc| {
            let name = tc.draw(gs::from_regex("lock[a-z]{3,8}[.]json").fullmatch(true));
            let same = tc.draw(gs::booleans());
            let idx = tc.draw(gs::integers::<usize>().max_value(max_idx));
            let work = crate::test_support::TempWorkspace::new("data-path-lock").unwrap();
            let lock = work.path().join(&name);
            let target = if same {
                work.path().join(".").join(&name)
            } else {
                work.path().join(format!("other-{name}"))
            };
            let self_gate = DataPathGate {
                baseline: Some(lock.clone()),
                write: Some(target),
            };
            assert_eq!(self_gate.validate().is_err(), same);
            let base = fixture["baseline"].to_string();
            let writer = DataPathGate {
                baseline: None,
                write: Some(lock.clone()),
            };
            assert_eq!(writer.apply(Out::ok("{}".into()), &base, "{}").exit_code, 0);
            let case = &cases[idx];
            let expected = u8::from(case["verdict"].as_str() == Some("review_required"));
            let checker = DataPathGate {
                baseline: Some(lock),
                write: None,
            };
            let set = case["set"].to_string();
            assert_eq!(
                checker.apply(Out::ok("{}".into()), &set, "{}").exit_code,
                expected,
                "{}",
                case["name"]
            );
            Ok(())
        });
    }
}
