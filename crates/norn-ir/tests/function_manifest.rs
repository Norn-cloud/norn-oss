#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    missing_docs,
    reason = "integration-test crate"
)]

use std::{fs, path::Path};

use hegel::generators as gs;
use norn_ir::RuntimeValue;
use norn_ir::canonical::canonical_json_of;
use norn_ir::function::{
    CacheOrigin, FunctionInvocation, FunctionManifest, FunctionOutcome, FunctionReceipt, MemberPin,
};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

#[test]
fn function_manifest_schemas_are_checked_in_and_current() {
    use norn_ir::function::{
        function_invocation_schema, function_manifest_schema, function_receipt_schema,
    };
    let schemas = [
        ("function_manifest.schema.json", function_manifest_schema()),
        (
            "function_invocation.schema.json",
            function_invocation_schema(),
        ),
        ("function_receipt.schema.json", function_receipt_schema()),
    ];
    super::support::assert_oracle(schemas, "function_manifest::");
}

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/function")
        .join(name);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn record<T: DeserializeOwned>(name: &str, seed: u64) -> T {
    let val: Value = serde_json::from_str(&fixture(name)).expect("fixture");
    serde_json::from_str(&super::support::reordered_json(&val, seed)).expect("decode")
}

fn manifest(p: &str) -> FunctionManifest {
    record(&format!("manifest.{p}.json"), 0)
}
fn invocation(p: &str) -> FunctionInvocation {
    record(&format!("invocation.{p}.json"), 0)
}
fn receipt(p: &str) -> FunctionReceipt {
    record(&format!("receipt.{p}.json"), 0)
}
fn text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).expect("utf8")
}

#[test]
fn function_records_canonicalize_identify_and_bind_under_any_member_order() {
    let golden: Value = serde_json::from_str(&fixture("golden.json")).expect("golden");
    crate::assert_hegel(48, |tc| {
        let profile = tc.draw(gs::from_regex("wasm|container|effectful").fullmatch(true));
        let seed = tc.draw(gs::integers::<u64>());
        let m: FunctionManifest = record(&format!("manifest.{profile}.json"), seed);
        let i: FunctionInvocation = record(&format!("invocation.{profile}.json"), seed);
        let r: FunctionReceipt = record(&format!("receipt.{profile}.json"), seed);
        for (kind, canon) in [
            ("manifest", canonical_json_of(&m)),
            ("invocation", canonical_json_of(&i)),
            ("receipt", canonical_json_of(&r)),
        ] {
            let name = format!("{kind}.{profile}.json");
            assert_eq!(text(canon.expect("canon")), fixture(&name).trim_end());
        }
        let ids = json!({
            "manifest": m.content_digest().expect("m").0,
            "executionProfile": m.execution_profile_digest().expect("p").0,
            "invocation": i.content_digest().expect("i").0,
            "inputIdentity": i.input_identity().expect("in").0,
            "dependencyToken": i.dependency.digest().expect("t").0,
            "actionKey": i.action_key(&m).expect("ak").0,
            "receipt": r.content_digest().expect("r").0,
            "resultIdentity": r.result_identity().expect("res").0,
        });
        assert_eq!(ids, golden[&profile]);
        assert_eq!(i.manifest, m.content_digest().expect("m"));
        assert_eq!(r.dispatch, i.content_digest().expect("i"));
        assert_eq!(
            r.execution_profile,
            m.execution_profile_digest().expect("p")
        );
        assert_eq!(r.input_identity, i.input_identity().expect("in"));
        assert_eq!(r.dependency_token, i.dependency.digest().expect("t"));
    });
}

#[test]
fn function_manifest_command_and_action_identities_are_separate() {
    crate::assert_hegel(16, |tc| {
        let tenant = tc.draw(gs::from_regex("tenant_[a-z]{1,8}").fullmatch(true));
        let m = manifest("container");
        let first = invocation("container");
        let mut second = first.clone();
        second.command_id = "cmd-thumbnail-doc-9-copy".to_owned();
        second.run.id = "run-copy".to_owned();
        assert_ne!(
            first.content_digest().expect("1"),
            second.content_digest().expect("2")
        );
        assert_eq!(
            first.action_key(&m).expect("1"),
            second.action_key(&m).expect("2")
        );
        let mut other = first.clone();
        tc.assume(tenant != first.tenant);
        other.tenant = tenant;
        assert_ne!(
            first.action_key(&m).expect("1"),
            other.action_key(&m).expect("2")
        );
        let mut relab = first.clone();
        if let Some(blob) = relab.blobs.get_mut("image") {
            blob.version = Some("v4".to_owned());
        }
        assert_eq!(
            first.input_identity().expect("1"),
            relab.input_identity().expect("2")
        );
        assert_ne!(
            first.content_digest().expect("1"),
            relab.content_digest().expect("2")
        );
        let mut new_c = first.clone();
        if let Some(blob) = new_c.blobs.get_mut("image") {
            blob.digest.0 = format!("sha256:{}", "b".repeat(64));
        }
        assert_ne!(
            first.input_identity().expect("1"),
            new_c.input_identity().expect("2")
        );
        assert_ne!(
            first.action_key(&m).expect("1"),
            new_c.action_key(&m).expect("2")
        );
    });
}

#[test]
fn function_manifest_dependency_token_covers_membership_and_order() {
    let base = invocation("wasm").dependency;
    crate::assert_hegel(64, |tc| {
        let pins = tc.draw(
            gs::btree_maps(
                gs::from_regex("msg-[0-9]{1,2}"),
                gs::integers::<u64>().max_value(3),
            )
            .max_size(4),
        );
        let members: Vec<_> = pins
            .into_iter()
            .map(|(key, version)| MemberPin { key, version })
            .collect();
        let order = tc.draw(gs::permutations(members.clone()));
        let token = |ms: &[MemberPin]| {
            let mut dep = base.clone();
            dep.predicates[0].members = ms.to_vec();
            dep.digest().expect("token")
        };
        assert_eq!(members == order, token(&members) == token(&order));
        let mut ext = members.clone();
        ext.push(MemberPin {
            key: "msg-new".to_owned(),
            version: 0,
        });
        assert_ne!(token(&members), token(&ext));
    });
}

#[test]
fn function_manifest_result_identity_excludes_metrics() {
    crate::check_property(1..=16, |cost| {
        let first = receipt("wasm");
        let mut retried = first.clone();
        retried.attempt = 2;
        retried.resources.cpu_millis = cost;
        retried.provenance.placement = "pool-eu-1/node-z".to_owned();
        retried.cache = CacheOrigin::Hit {
            action_key: first.dispatch.clone(),
        };
        assert_eq!(
            first.result_identity().expect("1"),
            retried.result_identity().expect("2")
        );
        assert_ne!(
            first.content_digest().expect("1"),
            retried.content_digest().expect("2")
        );
        let mut diff = first.clone();
        diff.outcome = FunctionOutcome::DeadlineExceeded {};
        assert_ne!(
            first.result_identity().expect("1"),
            diff.result_identity().expect("2")
        );
    });
}

#[test]
fn function_manifest_inputs_are_exact_decimals() {
    let with = |amount: &str| {
        let mut inv = invocation("wasm");
        inv.inputs.insert(
            "amount".to_owned(),
            RuntimeValue::from_json_text(amount).expect("dec"),
        );
        inv.input_identity().expect("id")
    };
    crate::check_property(9_007_199_254_740_990_u64..=9_007_199_254_741_024, |n| {
        let exact = n.to_string();
        assert_eq!(with(&exact), with(&format!("{n}.000")));
        assert_ne!(with(&exact), with(&n.saturating_add(1).to_string()));
        assert_ne!(with(&exact), with(&format!("{n}.00000000001")));
    });
}

#[test]
fn function_manifest_unknown_members_are_refused() {
    crate::assert_hegel(64, |tc| {
        let profile = tc.draw(gs::from_regex("wasm|container|effectful").fullmatch(true));
        let member = tc.draw(gs::from_regex("timestamp|extra|[a-z][A-Za-z]{0,11}").fullmatch(true));
        let extra = tc.draw(gs::integers::<i64>());
        let seed = tc.draw(gs::integers::<u64>());
        for kind in ["manifest", "invocation", "receipt"] {
            let name = format!("{kind}.{profile}.json");
            let mut val: Value = serde_json::from_str(&fixture(&name)).expect("fixture");
            let obj = val.as_object_mut().expect("object");
            tc.assume(!obj.contains_key(&member));
            obj.insert(member.clone(), json!(extra));
            let text = super::support::reordered_json(&val, seed);
            let refused = match kind {
                "manifest" => serde_json::from_str::<FunctionManifest>(&text).is_err(),
                "invocation" => serde_json::from_str::<FunctionInvocation>(&text).is_err(),
                _ => serde_json::from_str::<FunctionReceipt>(&text).is_err(),
            };
            assert!(refused, "{name} accepted {member}");
        }
    });
}
