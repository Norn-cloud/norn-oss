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

use norn_checker::Diagnostic;
use norn_checker::function::{
    AdmittedFunction, admit_function_manifest, check_function_invocation, check_function_receipt,
    codes, decode_function_invocation, decode_function_manifest, decode_function_receipt,
};
use norn_ir::function::{
    FunctionInvocation, FunctionManifest, FunctionReceipt, ImplementationFormat,
};

const PROFILES: [&str; 3] = ["wasm", "container", "effectful"];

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

fn invocation(profile: &str) -> FunctionInvocation {
    decode_function_invocation(&read(&format!("invocation.{profile}.json")))
        .unwrap_or_else(|findings| panic!("invocation.{profile}: {findings:?}"))
}

fn receipt(profile: &str) -> FunctionReceipt {
    decode_function_receipt(&read(&format!("receipt.{profile}.json")))
        .unwrap_or_else(|findings| panic!("receipt.{profile}: {findings:?}"))
}

fn admitted(profile: &str) -> AdmittedFunction {
    admit(&manifest(profile))
}

fn admit(manifest: &FunctionManifest) -> AdmittedFunction {
    admit_function_manifest(manifest).unwrap_or_else(|findings| panic!("{findings:?}"))
}

fn manifest_findings(manifest: &FunctionManifest) -> Vec<Diagnostic> {
    admit_function_manifest(manifest).err().unwrap_or_default()
}

fn found(findings: &[Diagnostic]) -> BTreeSet<(String, String)> {
    findings
        .iter()
        .map(|finding| {
            (
                finding.code.as_str().to_owned(),
                finding
                    .span
                    .as_ref()
                    .map_or_else(String::new, |span| span.pointer.clone()),
            )
        })
        .collect()
}

fn found_codes(findings: &[Diagnostic]) -> BTreeSet<String> {
    findings
        .iter()
        .map(|finding| finding.code.as_str().to_owned())
        .collect()
}

fn only(code: &str) -> BTreeSet<String> {
    BTreeSet::from([code.to_owned()])
}

#[test]
fn function_admission_admits_all_three_profiles() {
    for profile in PROFILES {
        let admitted = admitted(profile);
        assert_eq!(
            admitted.digest,
            manifest(profile).content_digest().expect("digest")
        );
        let invocation = invocation(profile);
        assert_eq!(
            check_function_invocation(&invocation, &admitted),
            Vec::new(),
            "invocation.{profile}"
        );
        assert_eq!(
            check_function_receipt(&receipt(profile), &invocation, &admitted),
            Vec::new(),
            "receipt.{profile}"
        );
    }
}

/// Every file under `fixtures/function/invalid` is refused with exactly the
/// expected code at the expected pointer, and every file is listed here.
#[test]
fn function_admission_refuses_every_negative_fixture() {
    let expected: [(&str, &str, &[&str]); 10] = [
        (
            "manifest.credential-locator.json",
            codes::EMBEDDED_SECRET,
            &["/implementation/locator"],
        ),
        (
            "invocation.bearer-authorization.json",
            codes::SECRET_INPUT,
            &["/inputs/authorization"],
        ),
        (
            "manifest.mutable-image-tag.json",
            codes::MUTABLE_IDENTITY,
            &["/implementation/locator"],
        ),
        (
            "manifest.bare-uri-code.json",
            codes::MUTABLE_IDENTITY,
            &["/implementation/digest"],
        ),
        (
            "manifest.missing-dependency-closure.json",
            codes::MISSING_DEPENDENCY_CLOSURE,
            &["/dependencyClosure"],
        ),
        (
            "manifest.determinism-without-evidence.json",
            codes::MISSING_DETERMINISM_EVIDENCE,
            &[
                "/determinism/qualified_wasm/importClosure",
                "/determinism/qualified_wasm/fuel",
            ],
        ),
        (
            "manifest.unbounded-output.json",
            codes::UNBOUNDED_RESOURCE,
            &["/bounds/maxOutputBytes"],
        ),
        (
            "invocation.secret-input.json",
            codes::SECRET_INPUT,
            &["/inputs/apiKey"],
        ),
        (
            "invocation.mutable-url-input.json",
            codes::MUTABLE_INPUT,
            &["/inputs/attachment"],
        ),
        (
            "invocation.object-key-blob.json",
            codes::MUTABLE_INPUT,
            &["/blobs/image/digest"],
        ),
    ];
    let listed: BTreeSet<String> = expected
        .iter()
        .map(|(file, _, _)| (*file).to_owned())
        .collect();
    let on_disk: BTreeSet<String> = fs::read_dir(fixture_dir().join("invalid"))
        .expect("invalid fixtures are listable")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .into_string()
                .expect("UTF-8 name")
        })
        .collect();
    assert_eq!(listed, on_disk, "every negative fixture has an expectation");

    for (file, code, pointers) in expected {
        let text = read(&format!("invalid/{file}"));
        let findings = if file.starts_with("manifest.") {
            let manifest = decode_function_manifest(&text)
                .unwrap_or_else(|findings| panic!("{file} decodes: {findings:?}"));
            manifest_findings(&manifest)
        } else {
            let invocation = decode_function_invocation(&text)
                .unwrap_or_else(|findings| panic!("{file} decodes: {findings:?}"));
            let profile = if file.contains("blob") {
                "container"
            } else {
                "wasm"
            };
            check_function_invocation(&invocation, &admitted(profile))
        };
        assert_eq!(found_codes(&findings), only(code), "{file}: {findings:?}");
        let expected: BTreeSet<(String, String)> = pointers
            .iter()
            .map(|pointer| (code.to_owned(), (*pointer).to_owned()))
            .collect();
        assert_eq!(found(&findings), expected, "{file}");
    }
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

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(32))]
    #[test]
    fn authored_host_refusal_does_not_depend_on_caller_supplied_pins(name in "host_[a-z]{1,10}", version in 0u16..500) {
        let mut host = pinned_host();
        host.runtime.id = name.clone(); host.runtime.version = format!("1.{version}.0");
        host.implementation.locator = Some(format!("{}/{}@{}",name,host.runtime.version,host.implementation.digest));
        let encoded = serde_json::to_string(&host).expect("encode");
        proptest::prop_assert_eq!(decode_function_manifest(&encoded).expect("decode"),host.clone());
        proptest::prop_assert_eq!(found_codes(&manifest_findings(&host)),only(codes::AUTHORED_HOST));
        host.runtime.version.push_str("-changed");
        proptest::prop_assert_eq!(found_codes(&manifest_findings(&host)),only(codes::AUTHORED_HOST));
    }
}
