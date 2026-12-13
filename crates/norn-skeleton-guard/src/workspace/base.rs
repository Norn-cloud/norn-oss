use crate::test_loc::TEST_LOC_BASELINE;
use std::path::Path;
use std::process::Command;

#[expect(
    clippy::disallowed_methods,
    reason = "reads the trusted base revision's test LOC baseline"
)]
pub(super) fn base_test_loc(root: &Path, base: Option<&str>) -> Result<Option<String>, String> {
    let Some(base) = base else {
        return Ok(None);
    };
    let output = Command::new("git")
        .current_dir(root)
        .args(["show", &format!("{base}:{TEST_LOC_BASELINE}")])
        .output()
        .map_err(|err| format!("read {base}:{TEST_LOC_BASELINE}: {err}"))?;
    if output.status.success() {
        String::from_utf8(output.stdout)
            .map(Some)
            .map_err(|err| err.to_string())
    } else {
        Ok(Some(
            serde_json::json!({ "rust": {}, "ts": {} }).to_string(),
        ))
    }
}
