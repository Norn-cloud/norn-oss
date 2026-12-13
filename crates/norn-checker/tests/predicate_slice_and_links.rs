//! Admission checks for `SliceKey::Predicate` and `DecisionOutput.links`.

use crate::ir_fixture as ir;

use norn_checker::Diagnostic;
use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn envelope(kind: &str, id: &str, payload: Value) -> TestResult<ArtifactEnvelope> {
    let dependencies = if kind == "action" {
        json!([ir::dependency("schedule.batch.rule", "rule", "1.0.0")])
    } else {
        json!([])
    };
    Ok(serde_json::from_value(
        ir::Envelope::draft(id, kind, "schedule", id, "1.0.0")
            .scoped(ir::demo_scope())
            .authored(Some("test.ts"))
            .depending_on(dependencies)
            .payload(payload),
    )?)
}

fn entity_artifacts() -> TestResult<Vec<ArtifactEnvelope>> {
    [
        ("schedule.Agent.entity", ir::object_type("schedule.Agent", json!([ir::primitive_property("agent_id", "text")]))),
        ("schedule.Plan.entity", json!({
            "name": "schedule.Plan",
            "properties": [ir::primitive_property("plan_id", "text"),
                {"id": "status", "type": ir::enum_type(&["draft", "committed"]), "default": "draft"}],
            "lifecycles": [ir::lifecycle("status", &["draft"], &["committed"],
                json!([ir::transition("commit_plan", &["draft"], "committed")]))]
        })),
        ("schedule.Commitment.entity", json!({
            "name": "schedule.Commitment",
            "properties": [
                ir::primitive_property("commitment_id", "text"),
                ir::primitive_property("agent_id", "text"),
                {"id": "starts_at", "type": {"kind": "timestamp", "timezone": "utc"}},
                {"id": "ends_at", "type": {"kind": "timestamp", "timezone": "utc"}},
                {"id": "derived_label", "type": {"kind": "text"}, "computed": crate::ir_fixture::computed_program("text-read-agent-id")}
            ],
            "links": [ir::link("for_agent", "schedule.Agent", "one", "many")]
        })),
    ].into_iter().map(|(id, object)| envelope("entity", id, ir::entity(object))).collect()
}

fn string_fields(fields: &[&str]) -> Value {
    let properties = fields
        .iter()
        .map(|&field| (field.to_owned(), json!({"type": "string"})))
        .collect();
    ir::closed_schema(Value::Object(properties), fields)
}

fn rule_artifact(rule_links_schema: Option<Value>) -> TestResult<ArtifactEnvelope> {
    let mut output_props = json!({
        "facts": {"type": "array", "items": ir::closed_schema(json!({
            "op": {"type": "string", "enum": ["create"]},
            "objectType": {"type": "string", "enum": ["schedule.Commitment"]},
            "key": {"type": "string"},
            "values": string_fields(&["commitment_id", "agent_id", "starts_at", "ends_at"])
        }), &["op", "objectType", "key", "values"])},
        "commands": {"type": "array", "items": ir::empty_schema()},
        "timers": {"type": "array", "items": ir::empty_schema()}
    });
    let mut required = vec!["facts", "commands", "timers"];
    if let Some(links_schema) = rule_links_schema {
        output_props
            .as_object_mut()
            .ok_or("output properties")?
            .insert("links".into(), links_schema);
        required.push("links");
    }
    envelope(
        "rule",
        "schedule.batch.rule",
        json!({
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
            "graph": ir::decision_table_graph("decision", &json!("[]"))
        }),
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
        json!({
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
    )?);
    Ok(artifacts)
}

fn check(artifacts: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    crate::checker_fixture::check_set(artifacts, &[])
}

fn assert_message(artifacts: &[ArtifactEnvelope], message: &str) {
    let findings = check(artifacts);
    assert!(
        findings.iter().any(|d| d.message.contains(message)),
        "{message}: {findings:?}"
    );
}

fn edit(
    artifact: &mut ArtifactEnvelope,
    mutate: impl FnOnce(&mut Value) -> TestResult,
) -> TestResult {
    let mut value = serde_json::to_value(&*artifact)?;
    mutate(&mut value)?;
    *artifact = serde_json::from_value(value)?;
    Ok(())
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
    edit(&mut artifacts[0], |agent| {
        agent["payload"]["objectType"]["links"] =
            json!([ir::link("preferred_plan", "schedule.Plan", "one", "many")]);
        Ok(())
    })?;
    assert_message(
        &artifacts,
        "must be covered by the action's declared writes",
    );
    Ok(())
}

#[test]
fn validates_link_values_properties_against_declared_non_computed_link_properties() -> TestResult {
    for (field, kind, has_properties, message) in [
        ("bogus", "string", false, Some("not declared")),
        ("role", "string", true, None),
        ("tag", "string", true, Some("computed")),
        ("role", "integer", true, Some("schema type does not match")),
    ] {
        let mut links = valid_links_schema();
        links["items"]["properties"]["values"] =
            ir::closed_schema(json!({field: {"type": kind}}), &[field]);
        let mut artifacts = base_artifacts(&valid_predicate_slice(), Some(links))?;
        if has_properties {
            edit(&mut artifacts[2], |commitment| {
                commitment["payload"]["objectType"]["links"][0]["properties"] = json!([
                    ir::primitive_property("role", "text"),
                    {"id": "tag", "type": {"kind": "text"}, "computed": crate::ir_fixture::computed_program("text-read-role")}
                ]);
                Ok(())
            })?;
        }
        if let Some(message) = message {
            assert_message(&artifacts, message);
        } else {
            assert_eq!(check(&artifacts), []);
        }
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
        for predicate in [filter, window] {
            let mut artifacts = base_artifacts(&predicate_slice(&predicate), None)?;
            edit(artifacts.last_mut().ok_or("action artifact")?, |action| {
                let schema = &mut action["payload"]["inputSchema"];
                schema["properties"][field_name] = field_schema.clone();
                schema["required"]
                    .as_array_mut()
                    .ok_or("required array")?
                    .push(json!(field_name));
                Ok(())
            })?;
            assert_message(&artifacts, "cannot be compared with property");
        }
    }
    Ok(())
}

#[test]
fn rejects_unmatched_source_or_target_in_multi_source_multi_link_schema() -> TestResult {
    let mut multi_source = valid_links_schema();
    multi_source["items"]["properties"]["sourceType"]["enum"] =
        json!(["schedule.Commitment", "schedule.Plan"]);
    assert_message(
        &base_artifacts(&valid_predicate_slice(), Some(multi_source))?,
        "sourceType",
    );

    let mut multi_link = valid_links_schema();
    multi_link["items"]["properties"]["link"]["enum"] = json!(["for_agent", "for_plan"]);
    multi_link["items"]["properties"]["targetType"]["enum"] =
        json!(["schedule.Agent", "schedule.Plan", "schedule.Commitment"]);
    let mut artifacts = base_artifacts(&valid_predicate_slice(), Some(multi_link))?;
    edit(&mut artifacts[2], |commitment| {
        commitment["payload"]["objectType"]["links"] = json!([
            ir::link("for_agent", "schedule.Agent", "one", "many"),
            ir::link("for_plan", "schedule.Plan", "one", "many")
        ]);
        Ok(())
    })?;
    assert_message(&artifacts, "targetType");
    Ok(())
}
