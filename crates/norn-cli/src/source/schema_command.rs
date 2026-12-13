//! `norn source schema`: read a pack's pinned source originals with the format
//! reader its manifest names and print the discovered source schema, the loss
//! report counts and every reader diagnostic. Nothing is written; an error
//! diagnostic or a missing schema refuses.

use crate::cell::read_regular_file_bounded;
use clap::Args;
use norn_formats::manifest::Manifest;
use norn_ir::DiagnosticSeverity;
use std::path::PathBuf;

const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Args)]
pub(super) struct SchemaArgs {
    /// Source-reading manifest JSON (`format`, `originalsBase`, `observedAt`, `admission`, `projection`).
    manifest: PathBuf,
    /// Directory holding each pinned UTF-8 original at its path under `originalsBase`.
    #[arg(long)]
    originals: PathBuf,
}

pub(super) fn execute(args: &SchemaArgs) -> Result<(String, bool), String> {
    let text = read_regular_file_bounded(&args.manifest, MAX_MANIFEST_BYTES, "manifest")?;
    let manifest: Manifest =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", args.manifest.display()))?;
    let limit = u64::try_from(norn_formats::xsd::MAX_FILE_BYTES).map_err(|e| e.to_string())?;
    let import = manifest.read(|relative| {
        read_regular_file_bounded(&args.originals.join(relative), limit, "original")
            .map(String::into_bytes)
    })?;
    let admitted = import.source_schema.is_some()
        && !import
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == DiagnosticSeverity::Error);
    let report = serde_json::json!({
        "sourceSchema": import.source_schema,
        "loss": import.loss_report.summary(),
        "diagnostics": import.diagnostics,
    });
    let document = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
    Ok((document, admitted))
}

#[cfg(test)]
#[allow(clippy::expect_used, reason = "fixed synthetic schema fixtures")]
mod tests {
    use norn_testkit::hegel::generators as gs;
    use serde_json::json;

    #[test]
    fn source_schema_reads_only_pinned_originals() {
        crate::test_support::assert_hegel(8, |tc| {
            let prefix = tc.draw(gs::from_regex("[a-z]{3,8}").fullmatch(true));
            let wrong_sha = tc.draw(gs::from_regex("[0-9a-f]{64}").fullmatch(true));
            let contract = tc.draw(gs::from_regex("[a-z]{2,6}[.]json").fullmatch(true));
            let dir = tempfile::tempdir().expect("dir");
            let xsd =
                include_bytes!("../../../norn-formats/tests/fixtures/synthetic/invoice-shaped.xsd");
            std::fs::write(dir.path().join("invoice.xsd"), xsd).expect("xsd");
            let source = include_str!("../../../norn-formats/tests/fixtures/synthetic/source.json");
            let mut admission: serde_json::Value = serde_json::from_str(source).expect("source");
            let sha = norn_formats::contract::sha256_hex(xsd);
            let base = format!("https://example.test/{prefix}/");
            let pin = format!("{base}invoice.xsd");
            for (target, digest, admitted) in [
                (pin.as_str(), &sha, Some(true)),
                (pin.as_str(), &wrong_sha, Some(wrong_sha == sha)),
                ("https://example.test/x.xsd", &sha, None),
            ] {
                admission["files"] = json!([{"path": target, "sha256": digest}]);
                let manifest = json!({"format": "xsd", "originalsBase": base, "observedAt": "2026-11-11T00:00:00Z", "admission": admission, "projection": {"contract": contract, "select": ["x"]}});
                let path = dir.path().join("manifest.json");
                std::fs::write(&path, manifest.to_string()).expect("manifest");
                let args = super::SchemaArgs {
                    manifest: path,
                    originals: dir.path().to_path_buf(),
                };
                let outcome = super::execute(&args).ok();
                assert_eq!(outcome.as_ref().map(|(_, admitted)| *admitted), admitted);
                assert!(outcome.is_none_or(|(report, _)| report.contains("\"loss\": {")));
            }
            Ok(())
        });
    }
}
