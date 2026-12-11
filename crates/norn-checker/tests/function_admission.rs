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

use crate::checker_fixture::{code_pointers, codes_of, diagnostic_cases};
use norn_checker::Diagnostic;
use norn_checker::function::{
    AdmittedFunction, admit_function_manifest, check_function_invocation, check_function_receipt,
    codes, decode_function_invocation, decode_function_manifest, decode_function_receipt,
};
use norn_ir::function::{
    FunctionInvocation, FunctionManifest, FunctionReceipt, ImplementationFormat,
};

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

fn found_codes(findings: &[Diagnostic]) -> BTreeSet<String> {
    codes_of(findings).into_iter().map(str::to_owned).collect()
}

fn only(code: &str) -> BTreeSet<String> {
    BTreeSet::from([code.to_owned()])
}

#[test]
fn function_admission_admits_all_three_profiles() {
    for profile in ["wasm", "container", "effectful"] {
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
    let expected: [(&str, &str, &[&str]); 10] = diagnostic_cases! {
        codes::EMBEDDED_SECRET, "manifest.credential-locator.json" => &["/implementation/locator"];
        codes::SECRET_INPUT, "invocation.bearer-authorization.json" => &["/inputs/authorization"];
        codes::MUTABLE_IDENTITY, "manifest.mutable-image-tag.json" => &["/implementation/locator"];
        codes::MUTABLE_IDENTITY, "manifest.bare-uri-code.json" => &["/implementation/digest"];
        codes::MISSING_DEPENDENCY_CLOSURE, "manifest.missing-dependency-closure.json" => &["/dependencyClosure"];
        codes::MISSING_DETERMINISM_EVIDENCE, "manifest.determinism-without-evidence.json" => &["/determinism/qualified_wasm/importClosure", "/determinism/qualified_wasm/fuel"];
        codes::UNBOUNDED_RESOURCE, "manifest.unbounded-output.json" => &["/bounds/maxOutputBytes"];
        codes::SECRET_INPUT, "invocation.secret-input.json" => &["/inputs/apiKey"];
        codes::MUTABLE_INPUT, "invocation.mutable-url-input.json" => &["/inputs/attachment"];
        codes::MUTABLE_INPUT, "invocation.object-key-blob.json" => &["/blobs/image/digest"];
    };
    let listed: BTreeSet<String> = expected
        .iter()
        .map(|(_, file, _)| (*file).to_owned())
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

    for (code, file, pointers) in expected {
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
        let actual: BTreeSet<_> = code_pointers(findings).into_iter().collect();
        assert_eq!(actual, expected, "{file}");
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
