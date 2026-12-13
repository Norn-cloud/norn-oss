use norn_checker::completeness::compare;
use norn_ir::completeness::{Origin, Probe, probe_schema, report_schema};

#[test]
#[allow(clippy::expect_used, reason = "generated schema contract oracle")]
fn generated_contract_and_permutation() -> Result<(), Box<dyn std::error::Error>> {
    let probe: Probe =
        serde_json::from_str(include_str!("../../../fixtures/completeness/commerce.json"))
            .expect("probe fixture");
    let report = compare(&probe).expect("synthetic completeness report");
    assert_eq!(report.origin, Origin::Synthetic);
    let probe = serde_json::to_value(probe)?;
    let report = serde_json::to_value(report)?;
    let schemas = [
        ("probe", probe_schema(), probe),
        ("report", report_schema(), report),
    ];
    norn_testkit::finite::check_oracle(schemas, |(name, schema, value)| {
        let file = format!("../../fixtures/completeness/{name}.schema.json");
        let golden = std::fs::read_to_string(file)?;
        assert_eq!(serde_json::to_string_pretty(&schema)?, golden.trim_end());
        assert!(jsonschema::validator_for(schema.as_value())?.is_valid(&value));
        Ok(())
    })
}
