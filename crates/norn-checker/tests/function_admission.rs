#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    missing_docs,
    reason = "integration-test crate"
)]

//! Function manifests, invocations, and receipts across all profiles, with fixture refusals.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use crate::checker_fixture::codes_of;
use norn_checker::Diagnostic;
use norn_checker::function::{admit_function_manifest, codes, decode_function_manifest};
use norn_ir::function::{FunctionManifest, ImplementationFormat};
use norn_testkit::hegel::generators as gs;

fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/function")
}

fn read(name: &str) -> String {
    let path = fixture_dir().join(name);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

fn manifest(profile: &str) -> FunctionManifest {
    decode_function_manifest(&read(&format!("manifest.{profile}.json")))
        .unwrap_or_else(|findings| panic!("manifest.{profile}: {findings:?}"))
}

fn manifest_findings(manifest: &FunctionManifest) -> Vec<Diagnostic> {
    admit_function_manifest(manifest).err().unwrap_or_default()
}

fn found_codes(findings: &[Diagnostic]) -> BTreeSet<String> {
    codes_of(findings).into_iter().map(str::to_owned).collect()
}

fn only(code: &str) -> BTreeSet<String> {
    BTreeSet::from([code.to_owned()])
}

fn pinned_host() -> FunctionManifest {
    let mut host = manifest("effectful");
    host.implementation.format = ImplementationFormat::Host;
    host.runtime.id = "fixture-host".into();
    host.runtime.version = "0.1.0".into();
    host.implementation.locator =
        Some(format!("fixture-host/0.1.0@{}", host.implementation.digest));
    host
}

#[test]
fn authored_host_refusal_does_not_depend_on_caller_supplied_pins() {
    crate::checker_fixture::hegel(32, |tc| {
        let name = tc.draw(gs::from_regex("host_[a-z]{1,10}"));
        let version = tc.draw(crate::checker_fixture::ints(0_u16, 499));
        let mut host = pinned_host();
        host.runtime.id = name.clone();
        host.runtime.version = format!("1.{version}.0");
        let (version, digest) = (&host.runtime.version, &host.implementation.digest);
        host.implementation.locator = Some(format!("{name}/{version}@{digest}"));
        let encoded = serde_json::to_string(&host).expect("encode");
        assert_eq!(
            decode_function_manifest(&encoded).expect("decode"),
            host.clone()
        );
        assert_eq!(
            found_codes(&manifest_findings(&host)),
            only(codes::AUTHORED_HOST)
        );
        host.runtime.version.push_str("-changed");
        assert_eq!(
            found_codes(&manifest_findings(&host)),
            only(codes::AUTHORED_HOST)
        );
    });
}
