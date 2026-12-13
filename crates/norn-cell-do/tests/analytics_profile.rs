//! / HOST-READ-5: on a host with an analytics engine, `:profile` is
//! computed by the engine and equals the exact profile of the same snapshot,
//! normalizing only the engine label and the scan bound it reports. A derived
//! question on the engine is admitted through the derived metric space
//! (METRIC-UNIT-PARTITION-1), as on a host without one.
#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    missing_docs,
    reason = "engine correspondence over the seeded demo cell"
)]

use super::analytics_backend::{Engine, Settings};
use crate::hosted::request as http_request;
use norn_api::analytics_routes::{EngineAnswer, EngineCall, Transport};
use norn_api::host::DevHost;
use norn_cell::engine::NativeEngine;
use norn_cell_do::olap::InProcess;
use norn_cell_do::principal::{DEMO_FIXTURES, FixturePrincipals};
use norn_cell_do::server;
use serde_json::Value;

const MEMBER: Option<&str> = Some("Bearer fixture:admin@demo");
const SCOPE: &str = "orgId=org_demo&environmentId=dev";

fn profile_of(response: &server::Response) -> Value {
    assert_eq!(response.status, 200, "{}", response.body);
    let mut document: Value = serde_json::from_str(&response.body).unwrap();
    let object = document.as_object_mut().unwrap();
    object.remove("engine");
    object.remove("scanLimit");
    document
}

fn engine_demo() -> (
    DevHost<NativeEngine>,
    FixturePrincipals,
    tempfile::TempDir,
    InProcess<Engine>,
) {
    let (host, principals) = crate::hosted::demo_host(DEMO_FIXTURES).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let engine = Engine::new(Settings {
        root: dir.path().to_path_buf(),
        memory_limit: "256MB".into(),
        threads: 1,
    });
    (host, principals, dir, InProcess(engine.unwrap()))
}

#[test]
fn the_engine_profile_equals_the_exact_profile_of_every_demo_type() {
    let (host, principals, _dir, transport) = engine_demo();
    let names = host.object_type_names().unwrap();
    assert_ne!(names.len(), 0);
    for name in names {
        let path = format!("/v1/objects/{name}:profile");
        let request = http_request("GET", &path, SCOPE, MEMBER, 0, "");
        let exact = server::handle(&host, &principals, &request);
        let engine = server::analytics(&host, &principals, &transport, None, &request)
            .expect("an engine route");
        let engine_document: Value = serde_json::from_str(&engine.body).unwrap();
        assert_eq!(
            engine_document["engine"],
            super::analytics_backend::ENGINE_ID.as_str(),
            "{name}"
        );
        crate::storage::assert_oracle!(&name, profile_of(&engine), profile_of(&exact));
    }
}

/// A transport whose engine answers `profile` and then has `edit` applied.
struct Edited<F>(InProcess<Engine>, F);

impl<F: Fn(&mut EngineAnswer) + Send + Sync> Transport for Edited<F> {
    fn capabilities(&self) -> norn_cell::analytics::EngineCapabilities {
        self.0.capabilities()
    }
    fn resumed(&self) -> Option<EngineAnswer> {
        None
    }
    fn call(&self, call: &EngineCall) -> Option<EngineAnswer> {
        let mut answer = self.0.call(call)?;
        if call.op == "profile" {
            (self.1)(&mut answer);
        }
        Some(answer)
    }
}
