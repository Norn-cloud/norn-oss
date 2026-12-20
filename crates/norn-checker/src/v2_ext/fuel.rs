use super::{
    EXT, ProgramFacts, admit_rule_cached, aliases, at, decode, env, extensions, laws, programs,
    snapshot_env,
};
use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};

#[must_use]
pub fn rule_fuel_risks(artifacts: &[ArtifactEnvelope]) -> Vec<Value> {
    let mut risks = Vec::new();
    let mut declared = extensions(artifacts);
    declared.sort_by(|(a, _), (b, _)| a.artifact_id.cmp(&b.artifact_id));
    for (artifact, payload) in declared {
        let mut record =
            |action_id: Option<&str>, rule_id: &str, pointer: &str, facts: &ProgramFacts| {
                if facts.over_budget() {
                    let report = facts.totality_report();
                    risks.push(json!({
                        "artifactId": artifact.artifact_id,
                        "actionId": action_id,
                        "ruleId": rule_id,
                        "pointer": pointer,
                        "status": "unproved",
                        "costBound": report.cost_bound,
                        "budget": facts.admitted().budget(),
                        "traps": report.traps,
                        "escapesOutput": facts.escapes_output(),
                    }));
                }
            };
        if let Some(action) = at(&payload, EXT).get("action") {
            let action_id = at(action, "/contract/actionId").as_str();
            let scope = snapshot_env(aliases(action).into_keys());
            for program in programs(action) {
                if let Ok((rule, facts)) = admit_rule_cached(program.rule, &scope) {
                    record(action_id, &rule.rule_id, &program.pointer, &facts);
                }
            }
        }
        for (pointer, raw) in laws(&payload) {
            if let Ok(rule) = decode(&raw)
                && let Ok(facts) = ProgramFacts::admit_rule(&rule, &env(&rule.slice))
            {
                record(None, &rule.rule_id, &pointer, &facts);
            }
        }
    }
    risks
}
