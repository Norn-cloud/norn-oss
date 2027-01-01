use std::collections::BTreeMap;
use std::path::Path;

use norn_api::policy::LocalActor;
use norn_api::runtime::HttpRequest;
use norn_cell::engine::NativeEngine;
use norn_cell::{HostStore, PayloadLimit, StoreOptions};
use serde_json::{Value, json};

use crate::carried_markings::{Failure, kept, opened, opened_with, template_db};

const ENOUGH: usize = 1 << 20;
const PLAN: &str = "/v1/cell/definitions:plan";
const APPLY: &str = "/v1/cell/definitions:apply";

fn limited(bytes: usize) -> StoreOptions {
    StoreOptions {
        payload_limit: PayloadLimit::at_most(bytes),
        ..StoreOptions::default()
    }
}

fn posted(
    stored: &Path,
    options: StoreOptions,
    path: &str,
    body: &Value,
) -> Result<(u16, Value), Failure> {
    let request = HttpRequest {
        method: "POST".to_owned(),
        path: path.to_owned(),
        query: "orgId=org_demo&environmentId=dev".to_owned(),
        headers: BTreeMap::new(),
        body: body.to_string(),
    };
    let actor = LocalActor::new("owner@demo", vec!["owner".to_owned()]);
    let answer = opened_with(stored, &[], options)?.dispatch(&request, Some(&actor));
    Ok((answer.status, serde_json::from_str(&answer.body)?))
}

fn code(told: &Value) -> &str {
    ["/refusal/code", "/code"]
        .iter()
        .find_map(|at| told.pointer(at)?.as_str())
        .unwrap_or_default()
}

fn head(stored: &Path) -> Result<(u64, Option<u64>), Failure> {
    let store = kept(stored)?;
    let read = store.read();
    Ok((read.head_commit_seq()?, read.active_definitions_version()?))
}

fn added_type(fields: usize) -> Value {
    let properties: Vec<Value> = std::iter::once(json!({"id": "note", "type": {"kind": "text"}}))
        .chain((0..fields).map(|field| {
            json!({
                "id": format!("field{field}"), "type": {"kind": "text"},
                "constraints": {"nullable": true}
            })
        }))
        .collect();
    json!({
        "irVersion": "0.1", "artifactId": "sample.Added.entity", "kind": "entity",
        "namespace": "sample", "name": "Added", "version": "1.0.0", "lifecycle": "draft",
        "dependencies": [], "scope": {"orgId": "org_demo", "environmentId": "dev"},
        "provenance": {"source": "authoring_sdk"},
        "payload": {
            "entityVersion": "2.0",
            "objectType": {"name": "sample.Added", "properties": properties}
        }
    })
}

#[hegel::test(crate::hegel_cases(24))]
fn a_plan_and_an_install_refuse_the_same_definitions_as_too_large(tc: hegel::TestCase) {
    let fields = tc.draw(crate::ints(1_usize, 60));
    let place = tc.draw(crate::ints(0_u8, 3));
    let drawn = tc.draw(crate::ints(1_usize, ENOUGH));
    same_refusal(fields, place, drawn).unwrap();
}

fn same_refusal(fields: usize, place: u8, drawn: usize) -> Result<(), Failure> {
    let documents: Vec<Value> = serde_json::from_str(include_str!("fixtures/later_markings.json"))?;
    let template = template_db(|stored| opened(stored, &documents))?;
    let directory = tempfile::tempdir()?;
    let fresh = |name: &str| -> Result<_, Failure> {
        let stored = directory.path().join(name);
        std::fs::write(&stored, &template)?;
        Ok(stored)
    };
    let twin = fresh("twin.sqlite")?;
    let base = head(&twin)?.1.unwrap_or_default();
    let body = json!({"artifacts": [added_type(fields)], "expectedVersion": base});
    let (status, told) = posted(&twin, StoreOptions::default(), APPLY, &body)?;
    assert_eq!(status, 200, "{told}");
    let engine = NativeEngine::open_read_only(&twin)?;
    let set = HostStore::read_active_definitions(&engine)?
        .ok_or("no definitions")?
        .canonical_set
        .len();
    drop(engine);
    let bytes = match place {
        0 => set.saturating_sub(1),
        1 => set,
        2 => ENOUGH.saturating_mul(8),
        _ => drawn,
    };
    let stored = fresh("cell.sqlite")?;
    let before = head(&stored)?;
    let (plan_status, plan) = posted(&stored, limited(bytes), PLAN, &body)?;
    assert_eq!(head(&stored)?, before);
    let (status, told) = posted(&stored, limited(bytes), APPLY, &body)?;
    assert_eq!(status == 200, head(&stored)? != before, "{bytes}: {told}");
    let label = format!("{set} at {bytes}: {plan_status} {plan} / {status} {told}");
    assert!(bytes >= set || plan_status == 413, "{label}");
    assert!(place != 2 || (plan_status, status) == (200, 200), "{label}");
    if plan_status == 200 {
        assert!([200, 413].contains(&status), "{label}");
    } else {
        assert_eq!((plan_status, &plan), (status, &told), "{label}");
    }
    if status == 413 {
        assert_eq!(code(&told), "request.too_large", "{label}");
        let words = told.to_string();
        assert!(
            words.contains("the record of the change are each at most"),
            "{label}"
        );
        assert!(!words.contains(&set.to_string()) || bytes == set, "{label}");
    }
    let (status, told) = posted(&stored, StoreOptions::default(), PLAN, &body)?;
    assert_eq!(status, 200, "{told}");
    Ok(())
}
