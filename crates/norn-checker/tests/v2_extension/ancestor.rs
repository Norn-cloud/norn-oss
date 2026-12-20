use norn_checker::v2_ext::{check, codes};
use norn_ir::ArtifactEnvelope;
use serde_json::{Value, json};

const LAW_ID: &str = "treasury.Vault.label_balance_guard";
const ACTION_PTR: &str = "/payload/extensions/norn.v2~11.0.0/action";
const WRITE_PTR: &str = "/payload/extensions/norn.v2~11.0.0/action/writes/0/rule";

fn label_balance_guard_law() -> Value {
    super::vault_law(
        LAW_ID,
        &json!({
            "lets": [
                {"id": 0, "ty": {"kind": "text", "maxBytes": 32}, "op": {"kind": "read", "path": {"alias": "vault", "property": "label"}}},
                {"id": 1, "ty": {"kind": "text", "maxBytes": 32}, "op": {"kind": "const", "value": {"kind": "text", "value": "open"}}},
                {"id": 2, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "eq", "lhs": 0, "rhs": 1}},
                {"id": 3, "ty": {"kind": "int", "lo": 0, "hi": 1000}, "op": {"kind": "read", "path": {"alias": "vault", "property": "balance"}}},
                {"id": 4, "ty": {"kind": "int", "lo": 0, "hi": 0}, "op": {"kind": "const", "value": {"kind": "int", "value": 0}}},
                {"id": 5, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "eq", "lhs": 3, "rhs": 4}},
                {"id": 6, "ty": {"kind": "bool"}, "op": {"kind": "bin", "fun": "or", "lhs": 2, "rhs": 5}}
            ],
            "result": 6
        }),
    )
}

fn parent_vault(vault_base: &Value) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    let mut doc = vault_base.clone();
    doc.pointer_mut("/payload/extensions/norn.v2~11.0.0")
        .and_then(Value::as_object_mut)
        .ok_or("parent v2 extension")?
        .insert("laws".to_owned(), json!([label_balance_guard_law()]));
    Ok(serde_json::from_value(doc)?)
}

fn child_vault(vault_base: &Value) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    let mut doc = vault_base.clone();
    let root = doc.as_object_mut().ok_or("child root")?;
    root.insert("artifactId".to_owned(), json!("treasury.SubVault.entity"));
    root.insert("name".to_owned(), json!("SubVault"));
    let payload = doc
        .pointer_mut("/payload")
        .and_then(Value::as_object_mut)
        .ok_or("child payload")?;
    payload.insert(
        "objectType".to_owned(),
        json!({
            "name": "treasury.SubVault",
            "extends": "treasury.Vault",
            "properties": [
                {"id": "note", "type": {"kind": "text"}}
            ]
        }),
    );
    payload.insert(
        "extensions".to_owned(),
        json!({
            "norn.v2/1.0.0": {
                "object": {
                    "name": "treasury.SubVault",
                    "extends": "treasury.Vault",
                    "version": "1.0.0",
                    "properties": {
                        "note": {"type": {"kind": "text", "maxBytes": 32}}
                    }
                }
            }
        }),
    );
    Ok(serde_json::from_value(doc)?)
}

fn child_writer(
    action_base: &Value,
    action_name: &str,
    property: &str,
) -> Result<ArtifactEnvelope, Box<dyn std::error::Error>> {
    let mut doc = action_base.clone();
    let action_id = format!("treasury.{action_name}");
    let root = doc.as_object_mut().ok_or("writer root")?;
    root.insert(
        "artifactId".to_owned(),
        json!(format!("{action_id}.action")),
    );
    root.insert("name".to_owned(), json!(action_name));
    doc.pointer_mut("/payload")
        .and_then(Value::as_object_mut)
        .ok_or("writer payload")?
        .insert("actionId".to_owned(), json!(&action_id));
    let ext = doc
        .pointer_mut("/payload/extensions/norn.v2~11.0.0")
        .and_then(Value::as_object_mut)
        .ok_or("writer v2 extension")?;
    ext.insert("refusals".to_owned(), json!([]));
    let action = ext
        .get_mut("action")
        .and_then(Value::as_object_mut)
        .ok_or("writer v2 action")?;
    action.insert(
        "contract".to_owned(),
        json!({
            "actionId": &action_id,
            "actionVersion": "2",
            "bindings": [{"name": "vault", "objectType": "treasury.SubVault", "mode": "pin"}]
        }),
    );
    action.insert("inputSchema".to_owned(), json!({}));
    action.insert(
        "slice".to_owned(),
        json!([{"key": "triggerObject", "name": "vault", "objectType": "treasury.SubVault"}]),
    );
    action.insert(
        "writes".to_owned(),
        json!([{
            "binding": "vault",
            "objectType": "treasury.SubVault",
            "property": property,
            "rule": {
                "ruleId": format!("{action_id}.write.vault.{property}"),
                "ruleVersion": "3",
                "params": {},
                "output": {"kind": "text", "maxBytes": 32},
                "slice": [{"key": "triggerObject", "name": "vault", "objectType": "treasury.SubVault"}],
                "program": {
                    "params": [],
                    "body": {
                        "lets": [
                            {"id": 0, "ty": {"kind": "text", "maxBytes": 32}, "op": {"kind": "const", "value": {"kind": "text", "value": "used"}}}
                        ],
                        "result": 0
                    }
                }
            }
        }]),
    );
    action.insert("preconditions".to_owned(), json!([]));
    action.insert("refusals".to_owned(), json!([]));
    action.remove("confidentialOutcome");
    Ok(serde_json::from_value(doc)?)
}

fn arrangements(
    markings: &ArtifactEnvelope,
    parent: &ArtifactEnvelope,
    child: &ArtifactEnvelope,
    writer: &ArtifactEnvelope,
) -> [(&'static str, Vec<ArtifactEnvelope>, Vec<ArtifactEnvelope>); 4] {
    [
        (
            "parent_before_child",
            vec![
                markings.clone(),
                parent.clone(),
                child.clone(),
                writer.clone(),
            ],
            Vec::new(),
        ),
        (
            "child_before_parent",
            vec![
                writer.clone(),
                child.clone(),
                parent.clone(),
                markings.clone(),
            ],
            Vec::new(),
        ),
        (
            "installed_parent_base",
            vec![child.clone(), writer.clone()],
            vec![markings.clone(), parent.clone()],
        ),
        (
            "installed_hierarchy_base",
            vec![writer.clone()],
            vec![markings.clone(), parent.clone(), child.clone()],
        ),
    ]
}

#[test]
fn child_writer_inherits_governing_marked_parent_law_and_frames_disjoint_writes()
-> Result<(), Box<dyn std::error::Error>> {
    let spec: Value = serde_json::from_str(include_str!("../fixtures/v2/confidential_vault.json"))?;
    let base = spec
        .get("base")
        .and_then(Value::as_array)
        .ok_or("missing base array")?;
    let markings: ArtifactEnvelope =
        serde_json::from_value(base.first().ok_or("missing markings")?.clone())?;
    let vault_base = base.get(1).ok_or("missing parent vault")?;
    let action_base = base.get(2).ok_or("missing action template")?;
    let parent = parent_vault(vault_base)?;
    let child = child_vault(vault_base)?;
    let participating = child_writer(action_base, "relabel_sub", "label")?;
    let disjoint = child_writer(action_base, "note_sub", "note")?;

    for (name, candidates, installed) in arrangements(&markings, &parent, &child, &participating) {
        let diags = check(&candidates, &installed);
        assert!(
            !diags.iter().any(|d| d.code.as_str() == codes::CORE_ADMIT),
            "case={name}: unexpected core admission diagnostic: {diags:?}"
        );
        assert!(
            diags.iter().all(|d| {
                d.code.as_str() == codes::IFC_FLOW
                    && d.artifact_id.as_deref() == Some("treasury.relabel_sub.action")
            }),
            "case={name}: expected only writer IFC flow diagnostics: {diags:?}"
        );
        assert!(
            diags.iter().any(|d| {
                d.span
                    .as_ref()
                    .is_some_and(|span| span.pointer == ACTION_PTR)
                    && d.message.contains(LAW_ID)
                    && d.message
                        .contains("whether it commits or refuses depends on")
            }),
            "case={name}: missing inherited governing commit flow diagnostic: {diags:?}"
        );
        assert!(
            diags.iter().any(|d| {
                d.span
                    .as_ref()
                    .is_some_and(|span| span.pointer == WRITE_PTR)
                    && d.message.contains(LAW_ID)
                    && d.message.contains("treasury.SubVault.label")
            }),
            "case={name}: missing inherited governing write flow diagnostic: {diags:?}"
        );
    }

    for (name, candidates, installed) in arrangements(&markings, &parent, &child, &disjoint) {
        let diags = check(&candidates, &installed);
        assert!(
            diags.is_empty(),
            "case={name}: framed disjoint child writer must emit no diagnostics: {diags:?}"
        );
    }
    Ok(())
}
