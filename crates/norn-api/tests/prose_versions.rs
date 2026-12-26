#![cfg(not(target_arch = "wasm32"))]

use std::collections::BTreeMap;
use std::path::Path;

use norn_api::policy::LocalActor;
use norn_api::runtime::{CellRuntime, DEFAULT_LOCAL_CLOCK_MS, HttpRequest};
use norn_cell::engine::{NativeEngine, SqlEngine as _};
use norn_cell::{CommitBatch, StoreOptions};
use norn_kernel::{FactExpectation, FactKey, FactVersion};
use serde_json::{Value, json};

use crate::carried_markings::{Failure, filled, opened};
use crate::cell_fixture::{demo_scope, put_row, writes};

const SCAN: &str = "sample.Scan";
const EDIT: &str = "sample.scan.note.edit";

fn put(documents: &mut [Value], id: &str, path: &str, value: Value) -> Result<(), Failure> {
    let place = documents
        .iter_mut()
        .find(|document| document.get("artifactId") == Some(&json!(id)))
        .and_then(|document| document.pointer_mut(path))
        .ok_or_else(|| format!("{id} has no {path}"))?;
    *place = value;
    Ok(())
}

fn documents() -> Result<Vec<Value>, Failure> {
    let mut documents: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/later_markings.json"))?;
    let text = json!({"kind": "text", "maxBytes": 64});
    let slice = json!([{"key": "triggerObject", "name": "record", "objectType": SCAN}]);
    let scan = "sample.Scan.entity";
    let properties = json!({
        "code": {"type": text}, "graph": {"type": text}, "note": {"type": text, "prose": true}
    });
    let form = "/payload/extensions/norn.v2~11.0.0/object/properties";
    put(&mut documents, scan, form, properties)?;
    let object = json!({
        "name": SCAN, "implements": ["sample.Scanned"],
        "identity": [{"name": "coded", "properties": ["code"]}],
        "properties": [
            {"id": "code", "type": {"kind": "text"}},
            {"id": "graph", "type": {"kind": "text"}},
            {"id": "note", "type": {"kind": "text"}}
        ]
    });
    put(&mut documents, scan, "/payload/objectType", object)?;
    let rule = json!({
        "ruleId": "sample.scan.note.edit.write.record.note", "ruleVersion": "3",
        "output": text, "params": {"text": text}, "slice": slice,
        "program": {
            "params": [{"name": "text", "ty": text}],
            "body": {
                "lets": [{"id": 0, "ty": text, "op": {"kind": "param", "param": 0}}],
                "result": 0
            }
        }
    });
    let action = json!({
        "access": "sample.people", "scope": ["org", "environment"],
        "contract": {
            "actionId": EDIT, "actionVersion": "2",
            "bindings": [{"mode": "pin", "name": "record", "objectType": SCAN}]
        },
        "inputSchema": {"text": text}, "slice": slice,
        "writes": [{"binding": "record", "objectType": SCAN, "property": "note", "rule": rule}]
    });
    let edit = "sample.from_scan.action";
    let strings = |name: &str| {
        json!({
            "type": "object", "additionalProperties": false, "required": [name],
            "properties": {name: {"type": "string"}}
        })
    };
    for (path, value) in [
        (
            "/payload/extensions/norn.v2~11.0.0",
            json!({"action": action, "proseEdit": "note"}),
        ),
        ("/payload/actionId", json!(EDIT)),
        (
            "/payload/inputSchema/properties",
            json!({"ids": strings("record"), "input": strings("text")}),
        ),
        (
            "/payload/writes",
            json!([{"change": "modified", "entityKind": SCAN}]),
        ),
        ("/name", json!("scan.note.edit")),
        ("/artifactId", json!("sample.scan.note.edit.action")),
    ] {
        put(&mut documents, edit, path, value)?;
    }
    let people = "sample.people.policy";
    for (name, value) in [("actions", json!([EDIT])), ("resourceType", json!(SCAN))] {
        let path = format!("/payload/rules/0/{name}");
        put(&mut documents, people, &path, value)?;
    }
    Ok(documents)
}

fn scan(code: &str, note: &str, tick: u64) -> CommitBatch {
    let row = put_row(
        SCAN,
        "e1",
        [
            ("code", code.to_owned().into()),
            ("graph", "g".into()),
            ("note", note.to_owned().into()),
        ],
    );
    let time = DEFAULT_LOCAL_CLOCK_MS.saturating_add(tick);
    writes(demo_scope().key(), time, vec![row])
}

fn revised(stored: &Path, marked: bool) -> Result<(), Failure> {
    let mut first = scan("a", "ab", 10);
    first.writes.push(put_row(
        "sample.Card",
        "c1",
        [("label", "one".into()), ("cost", 7_i64.into())],
    ));
    filled(stored, &documents()?, &first)?;
    let mut second = scan("b", "ab", 20);
    if marked {
        second.marking_reads = vec![FactExpectation {
            key: FactKey::new("sample.Card", "c1"),
            expected: FactVersion(1),
        }];
    }
    filled(stored, &[], &second)?;
    filled(stored, &[], &scan("c", "abc", 30))?;
    let engine = NativeEngine::open(stored, StoreOptions::default())?;
    for lifted in [
        "DELETE FROM _norn_marking_current WHERE object_type=?1 AND subject IN (SELECT subject FROM _norn_marking_subject WHERE object_type=?1 AND id=?2)",
        "UPDATE _norn_marking_snapshot SET nonempty_slots=0 WHERE object_type=?1 AND id=?2 AND is_current=1",
    ] {
        engine.execute(lifted, &[SCAN.into(), "e1".into()])?;
    }
    Ok(())
}

fn edited(
    runtime: &CellRuntime<NativeEngine>,
    role: &str,
    base: u64,
) -> Result<(u16, Value), Failure> {
    let body = json!({
        "baseVersion": base, "ops": [{"pos": 0, "insert": "x"}], "idempotencyKey": "k"
    });
    let request = HttpRequest {
        method: "POST".to_owned(),
        path: "/v1/objects/sample.Scan/e1/text/note".to_owned(),
        query: "orgId=org_demo&environmentId=dev".to_owned(),
        headers: BTreeMap::new(),
        body: body.to_string(),
    };
    let roles = vec![role.to_owned(), "member".to_owned()];
    let actor = LocalActor::new(format!("{role}@demo"), roles);
    let answer = runtime.dispatch(&request, Some(&actor));
    Ok((answer.status, serde_json::from_str(&answer.body)?))
}

#[test]
fn an_edit_is_not_moved_over_a_version_whose_identity_is_withheld() -> Result<(), Failure> {
    for (marked, role, base, placed) in [
        (true, "clerk", 1, false),
        (true, "clerk", 2, false),
        (true, "clerk", 3, true),
        (true, "holder", 1, true),
        (false, "clerk", 1, true),
    ] {
        let directory = tempfile::tempdir()?;
        let stored = directory.path().join("sample.sqlite");
        revised(&stored, marked)?;
        let runtime = opened(&stored, &[])?;
        let (status, answer) = edited(&runtime, role, base)?;
        let case = format!("{marked} {role} {base} {answer}");
        if placed {
            assert_eq!(status, 200, "{case}");
            assert_eq!(answer.get("text"), Some(&json!("xabc")), "{case}");
        } else {
            assert_eq!(status, 409, "{case}");
            assert_eq!(answer.get("code"), Some(&json!("prose.base_stale")));
            assert_eq!(answer.get("currentVersion"), Some(&json!(3)));
        }
    }
    Ok(())
}
