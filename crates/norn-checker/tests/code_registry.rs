use norn_checker::codes::{REGISTRY, severity_str};
use serde_json::json;

#[test]
fn cli_diagnostics_match_the_compiled_registry() -> std::io::Result<()> {
    let path = "../../tools/norn-ts/generated/diagnostics.json";
    let codes: Vec<_> = REGISTRY
        .iter()
        .map(|entry| {
            json!({
                "code": entry.code,
                "fix": entry.fix,
                "message": entry.message,
                "no_fix": entry.no_fix,
                "severity": severity_str(&entry.severity),
                "tier": entry.tier.as_str(),
            })
        })
        .collect();
    let rendered = serde_json::to_string_pretty(&json!({"codes": codes}))?;
    norn_testkit::finite::check_oracle([path], |file| {
        crate::checker_fixture::golden(file, &rendered)
    })
}
