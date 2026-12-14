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

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Control {
    assertion: String,
    trigger: Option<String>,
    verdict: norn_ir::completeness::Verdict,
    reason: norn_ir::completeness::Reason,
    replay: Option<usize>,
    remove: Option<usize>,
    #[serde(default)]
    set: std::collections::BTreeMap<String, serde_json::Value>,
}

#[test]
fn assembled_journeys_and_controls() -> Result<(), Box<dyn std::error::Error>> {
    use norn_ir::completeness::{Batch, Window};
    check_oracle(
        [("commerce", 32), ("operations", 41), ("publication", 49)],
        |(name, count)| {
            let read = |suffix: &str| {
                std::fs::read(format!("../../fixtures/completeness/{name}{suffix}.json"))
            };
            let mut probe: Probe = serde_json::from_slice(&read("")?)?;
            let policy = serde_json::from_slice(&read(".policy")?)?;
            for window in serde_json::from_slice::<Vec<Window>>(&read(".windows")?)? {
                probe.evidence.push(Batch {
                    pins: probe.pins.clone(),
                    observations: vec![],
                    window: Some(window),
                });
            }
            let cases: std::collections::BTreeMap<String, Control> =
                serde_json::from_slice(&read(".cases")?)?;
            assert_eq!(cases.len(), count, "{name}");
            check_oracle(cases, |(label, c)| {
                let mut input = probe.clone();
                let events = &mut input
                    .evidence
                    .first_mut()
                    .ok_or("missing batch")?
                    .observations;
                if let Some(i) = c.replay {
                    events.push(events.get(i).ok_or("missing replay")?.clone());
                }
                if let Some(i) = c.remove {
                    events.remove(i);
                }
                let mut wire = serde_json::to_value(input)?;
                for (path, value) in c.set {
                    *wire.pointer_mut(&path).ok_or(path)? = value;
                }
                let report = norn_checker::completeness::compare_reviewed(
                    &serde_json::from_value(wire)?,
                    Some(&policy),
                )?;
                let mut hits = report
                    .findings
                    .iter()
                    .filter(|f| f.assertion_id == c.assertion && f.trigger_ref == c.trigger);
                let hit = hits.next().ok_or_else(|| format!("{name}: {label}"))?;
                assert!(hits.next().is_none(), "{name}: {label}");
                assert_eq!(
                    (hit.verdict, hit.reason),
                    (c.verdict, c.reason),
                    "{name}: {label}"
                );
                Ok(())
            })
        },
    )
}
