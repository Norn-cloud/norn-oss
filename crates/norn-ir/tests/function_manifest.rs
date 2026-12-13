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

const PROFILES: [&str; 3] = ["wasm", "container", "effectful"];

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/function")
        .join(name);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn record<T: DeserializeOwned>(name: &str, seed: u64) -> T {
    let value: Value = serde_json::from_str(&fixture(name)).expect("fixture parses");
    serde_json::from_str(&super::support::reordered_json(&value, seed))
        .unwrap_or_else(|error| panic!("{name}: {error}"))
}

fn manifest(profile: &str) -> FunctionManifest {
    record(&format!("manifest.{profile}.json"), 0)
}

fn invocation(profile: &str) -> FunctionInvocation {
    record(&format!("invocation.{profile}.json"), 0)
}

fn receipt(profile: &str) -> FunctionReceipt {
    record(&format!("receipt.{profile}.json"), 0)
}

fn text(bytes: Vec<u8>) -> String {
    String::from_utf8(bytes).expect("canonical JSON is UTF-8")
}

#[test]
fn function_records_canonicalize_identify_and_bind_under_any_member_order() {
    let golden: Value = serde_json::from_str(&fixture("golden.json")).expect("golden parses");
    crate::assert_hegel(48, |tc| {
        let profile = tc.draw(gs::sampled_from(PROFILES.to_vec()));
        let seed = tc.draw(gs::integers::<u64>());
        let manifest: FunctionManifest = record(&format!("manifest.{profile}.json"), seed);
        let invocation: FunctionInvocation = record(&format!("invocation.{profile}.json"), seed);
        let receipt: FunctionReceipt = record(&format!("receipt.{profile}.json"), seed);
        for (record, canonical) in [
            ("manifest", canonical_json_of(&manifest)),
            ("invocation", canonical_json_of(&invocation)),
            ("receipt", canonical_json_of(&receipt)),
        ] {
            let name = format!("{record}.{profile}.json");
            assert_eq!(
                text(canonical.expect("canonical")),
                fixture(&name).trim_end()
            );
        }
        let identities = json!({
            "manifest": manifest.content_digest().expect("manifest").0,
            "executionProfile": manifest.execution_profile_digest().expect("profile").0,
            "invocation": invocation.content_digest().expect("invocation").0,
            "inputIdentity": invocation.input_identity().expect("inputs").0,
            "dependencyToken": invocation.dependency.digest().expect("token").0,
            "actionKey": invocation.action_key(&manifest).expect("action key").0,
            "receipt": receipt.content_digest().expect("receipt").0,
            "resultIdentity": receipt.result_identity().expect("result").0,
        });
        assert_eq!(identities, golden[profile]);
        assert_eq!(invocation.manifest, manifest.content_digest().expect("m"));
        assert_eq!(receipt.dispatch, invocation.content_digest().expect("i"));
        assert_eq!(
            receipt.execution_profile,
            manifest.execution_profile_digest().expect("p")
        );
        assert_eq!(
            receipt.input_identity,
            invocation.input_identity().expect("in")
        );
        assert_eq!(
            receipt.dependency_token,
            invocation.dependency.digest().expect("t")
        );
    });
}

#[test]
fn function_manifest_command_and_action_identities_are_separate() {
    crate::assert_hegel(16, |tc| {
        let tenant = tc.draw(hegel::generators::from_regex("tenant_[a-z]{1,8}"));
        let manifest = manifest("container");
        let first = invocation("container");
        let mut second = first.clone();
        second.command_id = "cmd-thumbnail-doc-9-copy".to_owned();
        second.run.id = "run-copy".to_owned();
        assert_ne!(
            first.content_digest().expect("first"),
            second.content_digest().expect("second")
        );
        assert_eq!(
            first.action_key(&manifest).expect("first"),
            second.action_key(&manifest).expect("second")
        );

        let mut other_tenant = first.clone();
        tc.assume(tenant != first.tenant);
        other_tenant.tenant = tenant;
        assert_ne!(
            first.action_key(&manifest).expect("first"),
            other_tenant.action_key(&manifest).expect("other"),
            "the default cache scope is the tenant"
        );

        let mut new_version_label = first.clone();
        if let Some(blob) = new_version_label.blobs.get_mut("image") {
            blob.version = Some("v4".to_owned());
        }
        assert_eq!(
            first.input_identity().expect("first"),
            new_version_label.input_identity().expect("relabelled"),
            "inputs are identified by content digest, not version labels"
        );
        assert_ne!(
            first.content_digest().expect("first"),
            new_version_label.content_digest().expect("relabelled")
        );

        let mut new_content = first.clone();
        if let Some(blob) = new_content.blobs.get_mut("image") {
            blob.digest.0 = format!("sha256:{}", "b".repeat(64));
        }
        assert_ne!(
            first.input_identity().expect("first"),
            new_content.input_identity().expect("new content")
        );
        assert_ne!(
            first.action_key(&manifest).expect("first"),
            new_content.action_key(&manifest).expect("new content")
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
        let members: Vec<MemberPin> = pins
            .into_iter()
            .map(|(key, version)| MemberPin { key, version })
            .collect();
        let order = tc.draw(gs::permutations(members.clone()));
        let token = |members: &[MemberPin]| {
            let mut dependency = base.clone();
            dependency.predicates[0].members = members.to_vec();
            dependency.digest().expect("token")
        };
        assert_eq!(members == order, token(&members) == token(&order));
        let mut extended = members.clone();
        extended.push(MemberPin {
            key: "msg-new".to_owned(),
            version: 0,
        });
        assert_ne!(token(&members), token(&extended));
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
            first.result_identity().expect("first"),
            retried.result_identity().expect("retried")
        );
        assert_ne!(
            first.content_digest().expect("first"),
            retried.content_digest().expect("retried")
        );

        let mut different = first.clone();
        different.outcome = FunctionOutcome::DeadlineExceeded {};
        assert_ne!(
            first.result_identity().expect("first"),
            different.result_identity().expect("different")
        );
    });
}

#[test]
fn function_manifest_inputs_are_exact_decimals() {
    let with = |amount: &str| {
        let mut invocation = invocation("wasm");
        invocation.inputs.insert(
            "amount".to_owned(),
            RuntimeValue::from_json_text(amount).expect("exact decimal"),
        );
        invocation.input_identity().expect("identity")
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
        let profile = tc.draw(gs::sampled_from(PROFILES.to_vec()));
        let member = tc.draw(gs::from_regex("timestamp|extra|[a-z][A-Za-z]{0,11}"));
        let extra = tc.draw(gs::integers::<i64>());
        let seed = tc.draw(gs::integers::<u64>());
        for kind in ["manifest", "invocation", "receipt"] {
            let name = format!("{kind}.{profile}.json");
            let mut value: Value = serde_json::from_str(&fixture(&name)).expect("fixture");
            let object = value.as_object_mut().expect("record object");
            tc.assume(!object.contains_key(&member));
            object.insert(member.clone(), json!(extra));
            let text = super::support::reordered_json(&value, seed);
            let refused = match kind {
                "manifest" => serde_json::from_str::<FunctionManifest>(&text).is_err(),
                "invocation" => serde_json::from_str::<FunctionInvocation>(&text).is_err(),
                _ => serde_json::from_str::<FunctionReceipt>(&text).is_err(),
            };
            assert!(refused, "{name} accepted the unknown member {member}");
        }
    });
}
