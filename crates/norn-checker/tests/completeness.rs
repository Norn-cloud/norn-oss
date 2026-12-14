use norn_checker::completeness::compare;
use norn_ir::completeness::{Origin, Probe, probe_schema, report_schema};
use norn_testkit::finite::check_oracle;

#[test]
fn generated_contract_and_permutation() -> Result<(), Box<dyn std::error::Error>> {
    let schemas = [("probe", probe_schema()), ("report", report_schema())];
    for (name, schema) in &schemas {
        let golden =
            std::fs::read_to_string(format!("../../fixtures/completeness/{name}.schema.json"))?;
        assert_eq!(serde_json::to_string_pretty(schema)?, golden.trim_end());
    }
    check_oracle(["commerce", "operations", "publication"], |name| {
        let mut probe: Probe = serde_json::from_slice(&std::fs::read(format!(
            "../../fixtures/completeness/{name}.json"
        ))?)?;
        let report = compare(&probe)?;
        assert_eq!(report.origin, Origin::Synthetic);
        let values = [
            serde_json::to_value(&probe)?,
            serde_json::to_value(&report)?,
        ];
        for ((_, schema), value) in schemas.iter().zip(values) {
            assert!(jsonschema::validator_for(schema.as_value())?.is_valid(&value));
        }
        probe.assertions.reverse();
        probe.bindings.reverse();
        for batch in &mut probe.evidence {
            batch.observations.reverse();
        }
        assert_eq!(compare(&probe)?, report);
        probe.evidence.extend_from_within(..);
        assert_eq!(compare(&probe)?, report);
        let event = probe
            .evidence
            .first_mut()
            .and_then(|b| b.observations.first_mut())
            .ok_or("missing observation")?;
        event.commit_ref.push_str("-conflict");
        assert_eq!(compare(&probe), Err("conflicting observation identity"));
        Ok(())
    })
}
