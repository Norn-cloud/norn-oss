//! Admission checks for `SliceKey::Predicate` and `DecisionOutput.links`.

use crate::ir_fixture as ir;

use norn_checker::Diagnostic;
use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn envelope(
    kind: &str,
    artifact_id: &str,
    payload: &Value,
    dependencies: &Value,
) -> TestResult<ArtifactEnvelope> {
    Ok(serde_json::from_value(
        ir::Envelope::draft(artifact_id, kind, "schedule", artifact_id, "1.0.0")
            .scoped(ir::demo_scope())
            .authored(Some("test.ts"))
            .depending_on(dependencies.clone())
            .payload(payload.clone()),
    )?)
}

fn entity_artifacts() -> TestResult<Vec<ArtifactEnvelope>> {
    let agent = envelope(
        "entity",
        "schedule.Agent.entity",
        &ir::entity(ir::object_type(
            "schedule.Agent",
            json!([ir::primitive_property("agent_id", "text")]),
        )),
        &json!([]),
    )?;
    let plan = envelope(
        "entity",
        "schedule.Plan.entity",
        &ir::entity(json!({
            "name": "schedule.Plan",
            "properties": [
                ir::primitive_property("plan_id", "text"),
                {"id": "status", "type": ir::enum_type(&["draft", "committed"]), "default": "draft"}
            ],
            "lifecycles": [ir::lifecycle("status", &["draft"], &["committed"], json!([ir::transition("commit_plan", &["draft"], "committed")]))]
        })),
        &json!([]),
    )?;
    let commitment = envelope(
        "entity",
        "schedule.Commitment.entity",
        &ir::entity(json!({
            "name": "schedule.Commitment",
            "properties": [
                ir::primitive_property("commitment_id", "text"),
                ir::primitive_property("agent_id", "text"),
                {"id": "starts_at", "type": {"kind": "timestamp", "timezone": "utc"}},
                {"id": "ends_at", "type": {"kind": "timestamp", "timezone": "utc"}},
                {"id": "derived_label", "type": {"kind": "text"}, "computed": "self.agent_id"}
            ],
            "links": [
                ir::link("for_agent", "schedule.Agent", "one", "many")
            ]
        })),
        &json!([]),
    )?;
    Ok(vec![agent, plan, commitment])
}

fn rule_artifact(rule_links_schema: Option<Value>) -> TestResult<ArtifactEnvelope> {
    let mut output_props = serde_json::Map::from_iter([
        (
            "facts".to_owned(),
            json!({
                "type": "array",
                "items": ir::closed_schema(json!({
                        "op": {"type": "string", "enum": ["create"]},
                        "objectType": {"type": "string", "enum": ["schedule.Commitment"]},
                        "key": {"type": "string"},
                        "values": ir::closed_schema(json!({
                                "commitment_id": {"type": "string"},
                                "agent_id": {"type": "string"},
                                "starts_at": {"type": "string"},
                                "ends_at": {"type": "string"}
                            }), &["commitment_id", "agent_id", "starts_at", "ends_at"])
                    }), &["op", "objectType", "key", "values"])
            }),
        ),
        (
            "commands".to_owned(),
            json!({"type": "array", "items": ir::empty_schema()}),
        ),
        (
            "timers".to_owned(),
            json!({"type": "array", "items": ir::empty_schema()}),
        ),
    ]);
    let mut required = vec!["facts", "commands", "timers"];
    if let Some(links_schema) = rule_links_schema {
        output_props.insert("links".to_owned(), links_schema);
        required.push("links");
    }
    envelope(
        "rule",
        "schedule.batch.rule",
        &json!({
            "ruleId": "schedule.batch",
            "ruleVersion": "2.0",
            "contract": "decide",
            "scopeRequired": ["orgId", "environmentId"],
            "inputSchema": ir::closed_schema(json!({
                    "slice": ir::empty_schema(),
                    "event": ir::empty_schema()
                }), &["slice", "event"]),
            "outputSchema": {
                "type": "object",
                "additionalProperties": false,
                "properties": output_props,
                "required": required
            },
            "graph": {
                "contentType": "application/vnd.gorules.decision",
                "nodes": [
                    {"id": "in", "name": "input", "type": "inputNode"},
                    {"id": "decision", "name": "decision", "type": "decisionTableNode", "content": {"hitPolicy": "first", "inputs": [{"id": "condition", "name": "condition", "type": "expression"}], "outputs": [{"id": "out_facts", "name": "facts", "field": "facts"}, {"id": "out_commands", "name": "commands", "field": "commands"}, {"id": "out_timers", "name": "timers", "field": "timers"}], "rules": [{"_id": "row_0", "condition": "", "out_facts": "[]", "out_commands": "[]", "out_timers": "[]"}]}},
                    {"id": "out", "name": "output", "type": "outputNode"}
                ],
                "edges": [
                    {"id": "edge_0", "sourceId": "in", "targetId": "decision", "type": "edge"},
                    {"id": "edge_1", "sourceId": "decision", "targetId": "out", "type": "edge"}
                ]
            }
        }),
        &json!([]),
    )
}

fn base_artifacts(
    slice_entry: &Value,
    rule_links_schema: Option<Value>,
) -> TestResult<Vec<ArtifactEnvelope>> {
    let mut artifacts = entity_artifacts()?;
    artifacts.push(rule_artifact(rule_links_schema)?);
    artifacts.push(envelope(
        "action",
        "schedule.plan.commit.action",
        &json!({
            "actionId": "schedule.plan.commit",
            "title": "Commit Plan",
            "scopeRequired": ["orgId", "environmentId"],
            "idempotent": true,
            "ledgered": true,
            "inputSchema": ir::closed_schema(json!({
                    "plan_id": {"type": "string"},
                    "agent_id": {"type": "string"},
                    "window_start": {"type": "string"},
                    "window_end": {"type": "string"},
                    "count_limit": {"type": "integer"}
                }), &["plan_id", "agent_id", "window_start", "window_end", "count_limit"]),
            "outputSchema": ir::empty_schema(),
            "slice": [
                {
                    "name": "agent",
                    "objectType": "schedule.Agent",
                    "key": {"property": {"from": "input", "property": "agent_id"}}
                },
                slice_entry
            ],
            "preconditions": ["len(slice.existing) >= 0"],
            "writes": [
                {"entityKind": "schedule.Plan", "change": "modified"},
                {"entityKind": "schedule.Commitment", "change": "created"}
            ],
            "synchronousRule": {"artifactId": "schedule.batch.rule", "version": "1.0.0"},
            "effectProgram": {
                "kind": "fire_transition",
                "objectKind": "schedule.Plan",
                "objectIdField": "plan_id",
                "entityArtifactId": "schedule.Plan.entity",
                "entityArtifactVersion": "1.0.0",
                "lifecycle": "status",
                "transition": "commit_plan"
            }
        }),
        &json!([ir::dependency("schedule.batch.rule", "rule", "1.0.0")]),
    )?);
    Ok(artifacts)
}

fn check(artifacts: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    crate::checker_fixture::check_set(artifacts, &[])
}

fn predicate_slice(predicate: &Value) -> Value {
    json!({
        "name": "existing",
        "objectType": "schedule.Commitment",
        "key": {"predicate": predicate}
    })
}

fn valid_predicate_slice() -> Value {
    predicate_slice(&json!({
        "filter": {"agent_id": "agent_id"},
        "window": {
            "property": "starts_at",
            "start": "window_start",
            "end": "window_end",
            "startInclusive": true,
            "endInclusive": false
        },
        "maxItems": 25
    }))
}

fn valid_links_schema() -> Value {
    decision_links(
        &["add"],
        &["schedule.Commitment"],
        &["for_agent"],
        &["schedule.Agent"],
    )
}

fn decision_links(ops: &[&str], sources: &[&str], links: &[&str], targets: &[&str]) -> Value {
    json!({
        "type": "array",
        "items": ir::closed_schema(json!({
                "op": {"type": "string", "enum": ops},
                "sourceType": {"type": "string", "enum": sources},
                "sourceKey": {"type": "string"},
                "link": {"type": "string", "enum": links},
                "targetType": {"type": "string", "enum": targets},
                "targetKey": {"type": "string"}
            }), &["op", "sourceType", "sourceKey", "link", "targetType", "targetKey"])
    })
}

#[test]
fn admits_valid_predicate_slice_and_checked_decision_links() -> TestResult {
    let artifacts = base_artifacts(&valid_predicate_slice(), Some(valid_links_schema()))?;
    let findings = check(&artifacts);
    assert_eq!(findings, [], "{findings:?}");
    Ok(())
}

#[test]
fn rejects_computed_property_type_mismatch_optional_and_out_of_range_predicate_slices() -> TestResult
{
    for (property, input, optional, cap, label) in [
        (
            "derived_label",
            "agent_id",
            false,
            None,
            "computed property",
        ),
        ("agent_id", "count_limit", false, None, "type mismatch"),
        (
            "agent_id",
            "agent_id",
            true,
            None,
            "optional predicate slice",
        ),
        ("agent_id", "agent_id", false, Some(0), "zero maxItems"),
        (
            "agent_id",
            "agent_id",
            false,
            Some(1001),
            "excessive maxItems",
        ),
    ] {
        let mut slice = predicate_slice(&json!({"filter": {property: input}}));
        if optional {
            slice["optional"] = json!(true);
        }
        if let Some(cap) = cap {
            slice["key"]["predicate"]["maxItems"] = json!(cap);
        }
        assert!(!check(&base_artifacts(&slice, None)?).is_empty(), "{label}");
    }
    Ok(())
}

#[test]
fn rejects_undeclared_or_uncaptured_decision_links() -> TestResult {
    let valid_slice = valid_predicate_slice();

    let mut remove_with_values = valid_links_schema();
    remove_with_values["items"]["properties"]["op"]["enum"] = json!(["remove"]);
    remove_with_values["items"]["properties"]["values"] = ir::empty_schema();
    for (label, schema) in [
        (
            "undeclared link",
            decision_links(
                &["add"],
                &["schedule.Commitment"],
                &["nonexistent_link"],
                &["schedule.Agent"],
            ),
        ),
        ("unbounded link", {
            let mut schema = valid_links_schema();
            schema["items"]["properties"]["link"] = json!({"type": "string"});
            schema
        }),
        ("values on remove-only links", remove_with_values),
    ] {
        assert!(
            !check(&base_artifacts(&valid_slice, Some(schema))?).is_empty(),
            "{label}"
        );
    }
    Ok(())
}

#[test]
fn rejects_slice_only_link_source_without_write_authority() -> TestResult {
    let mut artifacts = base_artifacts(
        &valid_predicate_slice(),
        Some(decision_links(
            &["add", "remove"],
            &["schedule.Agent"],
            &["preferred_plan"],
            &["schedule.Plan"],
        )),
    )?;
    let mut agent_json = serde_json::to_value(&artifacts[0])?;
    agent_json["payload"]["objectType"]["links"] =
        json!([ir::link("preferred_plan", "schedule.Plan", "one", "many")]);
    artifacts[0] = serde_json::from_value(agent_json)?;

    let findings = check(&artifacts);
    assert!(
        findings.iter().any(|d| d
            .message
            .contains("must be covered by the action's declared writes")),
        "slice-only link sourceType must be refused without write authority; got {findings:?}"
    );
    Ok(())
}

#[test]
fn validates_link_values_properties_against_declared_non_computed_link_properties() -> TestResult {
    let valid_slice = valid_predicate_slice();

    let mut unknown_on_empty = valid_links_schema();
    unknown_on_empty["items"]["properties"]["values"] =
        ir::closed_schema(json!({"bogus": {"type": "string"}}), &["bogus"]);
    let findings = check(&base_artifacts(&valid_slice, Some(unknown_on_empty))?);
    assert!(
        findings.iter().any(|d| d.message.contains("not declared")),
        "unknown link values key on empty-property link must fail closed; got {findings:?}"
    );

    let with_link_props = |values_schema: Value| -> TestResult<Vec<ArtifactEnvelope>> {
        let mut links = valid_links_schema();
        links["items"]["properties"]["values"] = values_schema;
        let mut artifacts = base_artifacts(&valid_slice, Some(links))?;
        let mut commitment_json = serde_json::to_value(&artifacts[2])?;
        commitment_json["payload"]["objectType"]["links"] = json!([{
            "id": "for_agent",
            "target": "schedule.Agent",
            "cardinality": {"to": "one", "from": "many"},
            "properties": [
                ir::primitive_property("role", "text"),
                {"id": "tag", "type": {"kind": "text"}, "computed": "self.role"}
            ]
        }]);
        artifacts[2] = serde_json::from_value(commitment_json)?;
        Ok(artifacts)
    };

    let good = ir::closed_schema(json!({"role": {"type": "string"}}), &["role"]);
    assert_eq!(check(&with_link_props(good)?), []);

    for (field, kind, message) in [
        ("tag", "string", "computed"),
        ("role", "integer", "schema type does not match"),
    ] {
        let schema = ir::closed_schema(json!({field: {"type": kind}}), &[field]);
        let findings = check(&with_link_props(schema)?);
        assert!(
            findings.iter().any(|d| d.message.contains(message)),
            "{field}: {findings:?}"
        );
    }
    Ok(())
}

#[test]
fn rejects_non_scalar_action_input_fields_in_predicate_slice_filter_and_window() -> TestResult {
    let non_scalar_inputs = [
        ("obj_input", ir::empty_schema()),
        (
            "arr_input",
            json!({"type": "array", "items": {"type": "string"}}),
        ),
        (
            "json_input",
            json!({"type": ["null", "boolean", "number", "string", "array", "object"]}),
        ),
    ];

    for (field_name, field_schema) in non_scalar_inputs {
        let filter = json!({"filter": {"agent_id": field_name}});
        let window = json!({
            "window": {
                "property": "starts_at",
                "start": field_name,
                "end": "window_end",
                "startInclusive": true,
                "endInclusive": false
            }
        });
        for (binding, predicate) in [("filter", filter), ("window", window)] {
            let mut artifacts = base_artifacts(&predicate_slice(&predicate), None)?;
            let action = artifacts.last_mut().ok_or("action artifact")?;
            let mut action_json = serde_json::to_value(&*action)?;
            let input_schema = &mut action_json["payload"]["inputSchema"];
            input_schema["properties"][field_name] = field_schema.clone();
            input_schema["required"]
                .as_array_mut()
                .ok_or("required array")?
                .push(json!(field_name));
            *action = serde_json::from_value(action_json)?;
            let findings = check(&artifacts);
            assert!(
                findings
                    .iter()
                    .any(|d| d.message.contains("cannot be compared with property")),
                "non-scalar {binding} input {field_name} must fail closed; got {findings:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn rejects_unmatched_source_or_target_in_multi_source_multi_link_schema() -> TestResult {
    let mut multi_source = valid_links_schema();
    multi_source["items"]["properties"]["sourceType"]["enum"] =
        json!(["schedule.Commitment", "schedule.Plan"]);
    let findings = check(&base_artifacts(
        &valid_predicate_slice(),
        Some(multi_source),
    )?);
    assert!(
        findings.iter().any(|d| d.message.contains("sourceType")),
        "unmatched sourceType in multi-source schema must fail closed; got {findings:?}"
    );

    let mut multi_link = valid_links_schema();
    multi_link["items"]["properties"]["link"]["enum"] = json!(["for_agent", "for_plan"]);
    multi_link["items"]["properties"]["targetType"]["enum"] =
        json!(["schedule.Agent", "schedule.Plan", "schedule.Commitment"]);
    let mut artifacts = base_artifacts(&valid_predicate_slice(), Some(multi_link))?;
    let mut commitment_json = serde_json::to_value(&artifacts[2])?;
    commitment_json["payload"]["objectType"]["links"] = json!([
        ir::link("for_agent", "schedule.Agent", "one", "many"),
        ir::link("for_plan", "schedule.Plan", "one", "many")
    ]);
    artifacts[2] = serde_json::from_value(commitment_json)?;
    let findings = check(&artifacts);
    assert!(
        findings.iter().any(|d| d.message.contains("targetType")),
        "unmatched targetType in multi-link schema must fail closed; got {findings:?}"
    );
    Ok(())
}
