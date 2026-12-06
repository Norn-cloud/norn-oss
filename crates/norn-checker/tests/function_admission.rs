#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::too_many_lines,
    missing_docs,
    reason = "integration-test crate"
)]

//! Function contract admission: the three records under all
//! three profiles admit, and every negative fixture under
//! `fixtures/function/invalid` (a mutable image tag or bare URI as code or
//! input identity, a secret input, a missing dependency closure, a
//! determinism claim without its evidence, an unbounded output) is refused
//! with exactly its code, plus the remaining rules exercised in code.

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
use norn_ir::RuntimeValue;
use norn_ir::function::{
    CacheOrigin, CachePolicy, Capability, DeterminismProfile, Digest, ExhaustedResource,
    FreshnessMode, FunctionInvocation, FunctionManifest, FunctionOutcome, FunctionReceipt,
    GoldenRun, ImplementationFormat, output_manifest_digest,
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

macro_rules! mutation_cases {
    ($($name:literal, $expected:expr => |$fixture:ident| $edit:block;)*) => {
        [$(($name, $expected, |$fixture| $edit)),*]
    };
}

#[test]
fn function_admission_manifest_rules() {
    type Case = (
        &'static str,
        (&'static str, &'static str),
        fn(&mut FunctionManifest),
    );
    let cases: &[Case] = &mutation_cases! {
        "abi", ("wasm", codes::UNSUPPORTED_ABI) => |candidate| {
            candidate.abi = "norn.function-abi/0".to_owned();
        };
        "capable", ("wasm", codes::PROFILE_MISMATCH) => |candidate| {
            candidate.capabilities.push(Capability {
                name: "net.egress".to_owned(),
                scope: "api.example.com".to_owned(),
            });
        };
        "packaged", ("wasm", codes::PROFILE_MISMATCH) => |candidate| {
            candidate.implementation.format = ImplementationFormat::OciImage;
        };
        "threaded", ("wasm", codes::INADMISSIBLE_EVIDENCE) => |candidate| {
            if let DeterminismProfile::QualifiedWasm(evidence) = &mut candidate.determinism {
                evidence.threads = Some(true);
                evidence.import_closure = Some(vec!["wasi_snapshot_preview1.fd_write".to_owned()]);
            }
        };
        "cached", ("container", codes::UNCACHEABLE_PROFILE) => |candidate| {
            candidate.cache = CachePolicy::ActionCache;
        };
        "conflicting", ("container", codes::CONFLICTING_GOLDEN_RUNS) => |candidate| {
            if let DeterminismProfile::HermeticContainer(evidence) = &mut candidate.determinism {
                evidence.golden_runs.push(GoldenRun {
                    placement: "pool-ap-1/node-d".to_owned(),
                    output_digest: Digest(format!("sha256:{}", "c".repeat(64))),
                });
            }
        };
        "one_placement", ("container", codes::MISSING_DETERMINISM_EVIDENCE) => |candidate| {
            if let DeterminismProfile::HermeticContainer(evidence) = &mut candidate.determinism {
                evidence.qualified = true;
                evidence.golden_runs.truncate(1);
            }
        };
        "networked", ("container", codes::INADMISSIBLE_EVIDENCE) => |candidate| {
            if let DeterminismProfile::HermeticContainer(evidence) = &mut candidate.determinism {
                evidence.network = Some(true);
            }
        };
        "tampered", ("container", codes::DEPENDENCY_CLOSURE_MISMATCH) => |candidate| {
            if let Some(closure) = &mut candidate.dependency_closure {
                closure.entries.pop();
            }
        };
        "empty_image", ("container", codes::MISSING_DEPENDENCY_CLOSURE) => |candidate| {
            if let Some(closure) = &mut candidate.dependency_closure {
                closure.entries.clear();
                closure.digest = closure.computed_digest().expect("digest");
            }
        };
        "zero", ("effectful", codes::UNBOUNDED_RESOURCE) => |candidate| {
            candidate.bounds.max_cpu_millis = Some(0);
        };
        "steps", ("container", codes::DUPLICATE_STEP) => |candidate| {
            let first = candidate.steps[0].clone();
            candidate.steps.push(first);
        };
    };
    for &(name, (profile, code), edit) in cases {
        let mut candidate = manifest(profile);
        edit(&mut candidate);
        assert_eq!(
            found_codes(&manifest_findings(&candidate)),
            only(code),
            "{name}"
        );
    }

    let mut qualified = manifest("container");
    if let DeterminismProfile::HermeticContainer(evidence) = &mut qualified.determinism {
        evidence.qualified = true;
    }
    qualified.cache = CachePolicy::ActionCache;
    assert_eq!(manifest_findings(&qualified), []);
}

#[test]
fn function_admission_invocation_rules() {
    type Case = (&'static str, &'static str, fn(&mut FunctionInvocation));
    let wasm = admitted("wasm");
    let check = |invocation: &FunctionInvocation| {
        found_codes(&check_function_invocation(invocation, &wasm))
    };

    let cases: &[Case] = &mutation_cases! {
        "fork", codes::FORK_PERFORM => |candidate| {
            candidate.world = "candidate-what-if-1".to_owned();
        };
        "other", codes::MANIFEST_MISMATCH => |candidate| {
            candidate.manifest = Digest(format!("sha256:{}", "a".repeat(64)));
        };
        "structured", codes::NON_SCALAR_INPUT => |candidate| {
            candidate.inputs.insert(
                "order".to_owned(),
                RuntimeValue::from_json_text("{\"lines\":[1,2]}").expect("value"),
            );
        };
        "bearer", codes::SECRET_INPUT => |candidate| {
            candidate.inputs.insert(
                "header".to_owned(),
                RuntimeValue::String("Bearer eyJhbGciOi".to_owned()),
            );
        };
        "stale_token", codes::FRESHNESS_SHAPE => |candidate| {
            candidate.dependency = norn_ir::function::RelevantStateToken::default();
        };
        "no_destination", codes::FRESHNESS_SHAPE => |candidate| {
            candidate.freshness = FreshnessMode::DestinationCas;
            candidate.destination = None;
        };
        "no_deadline", codes::UNBOUNDED_COMMAND => |candidate| {
            candidate.deadline_millis = 0;
            candidate.retry.max_cost_units = 0;
        };
        "blank", codes::INVOCATION_BLANK_VALUE => |candidate| {
            candidate.tenant = " ".to_owned();
        };
    };
    for &(name, expected, edit) in cases {
        let mut candidate = invocation("wasm");
        edit(&mut candidate);
        assert_eq!(check(&candidate), only(expected), "{name}");
    }

    let mut mentions = invocation("wasm");
    mentions.inputs.insert(
        "messageText".to_owned(),
        RuntimeValue::String("see https://example.com/menu for prices".to_owned()),
    );
    assert_eq!(
        check(&mentions).len(),
        0,
        "text that mentions a URL is data, not a mutable reference"
    );

    let container = admitted("container");
    let mut huge = invocation("container");
    if let Some(blob) = huge.blobs.get_mut("image") {
        blob.size_bytes = 64 * 1024 * 1024;
    }
    assert_eq!(
        found_codes(&check_function_invocation(&huge, &container)),
        only(codes::INPUT_BOUND)
    );

    let effectful = admitted("effectful");
    let mut retries = invocation("effectful");
    retries.retry.max_attempts = 9;
    assert_eq!(
        found_codes(&check_function_invocation(&retries, &effectful)),
        only(codes::UNBOUNDED_COMMAND),
        "the command cannot exceed the producer's attempt ceiling"
    );
}

#[test]
fn function_admission_receipt_rules() {
    type Case = (
        &'static str,
        &'static [(&'static str, &'static str)],
        fn(&mut FunctionReceipt),
    );
    let wasm = admitted("wasm");
    let dispatched = invocation("wasm");
    let check =
        |receipt: &FunctionReceipt| found(&check_function_receipt(receipt, &dispatched, &wasm));
    let at = |code: &str, pointer: &str| (code.to_owned(), pointer.to_owned());

    let cases: &[Case] = &mutation_cases! {
        "late", &[(codes::DISPATCH_MISMATCH, "/run")] => |candidate| {
            candidate.run.generation = 2;
        };
        "forged", &[(codes::DISPATCH_MISMATCH, "/dispatch"), (codes::DISPATCH_MISMATCH, "/inputIdentity")] => |candidate| {
            candidate.dispatch = Digest(format!("sha256:{}", "d".repeat(64)));
            candidate.input_identity = Digest(format!("sha256:{}", "e".repeat(64)));
        };
        "runtime", &[(codes::DISPATCH_MISMATCH, "/provenance/runtime")] => |candidate| {
            candidate.provenance.runtime = Digest(format!("sha256:{}", "f".repeat(64)));
        };
        "attempt", &[(codes::ATTEMPT_OUT_OF_RANGE, "/attempt")] => |candidate| {
            candidate.attempt = 3;
        };
        "tampered", &[(codes::OUTPUT_MANIFEST_MISMATCH, "/outcome/success/outputManifest")] => |candidate| {
            if let FunctionOutcome::Success(success) = &mut candidate.outcome {
                success.summary.insert(
                    "intent".to_owned(),
                    RuntimeValue::String("refund".to_owned()),
                );
            }
        };
        "oversized", &[(codes::SUMMARY_BOUND, "/outcome/success/summary")] => |candidate| {
            if let FunctionOutcome::Success(success) = &mut candidate.outcome {
                success.summary.insert(
                    "transcript".to_owned(),
                    RuntimeValue::String("x".repeat(40 * 1024)),
                );
                success.output_manifest =
                    output_manifest_digest(&success.outputs, &success.summary).expect("digest");
            }
        };
        "overran", &[(codes::BOUND_EXCEEDED, "/resources/cpuMillis")] => |candidate| {
            candidate.resources.cpu_millis = 101;
        };
    };
    for &(name, expected, edit) in cases {
        let mut candidate = receipt("wasm");
        edit(&mut candidate);
        let expected = expected.iter().map(|&(code, ptr)| at(code, ptr)).collect();
        assert_eq!(check(&candidate), expected, "{name}");
    }

    let mut exhausted = receipt("wasm");
    exhausted.outcome = FunctionOutcome::ResourceExhausted {
        resource: ExhaustedResource::Cpu,
    };
    exhausted.resources.cpu_millis = 101;
    assert_eq!(
        check(&exhausted).len(),
        0,
        "an exhausted attempt reports the use that stopped it"
    );

    let key = dispatched.action_key(&wasm.manifest).expect("key");
    let mut hit = receipt("wasm");
    hit.cache = CacheOrigin::Hit {
        action_key: key.clone(),
    };
    assert_eq!(
        check(&hit).len(),
        0,
        "a qualified WASM success may be served"
    );

    let mut wrong_key = receipt("wasm");
    wrong_key.cache = CacheOrigin::Hit {
        action_key: Digest(format!("sha256:{}", "0".repeat(64))),
    };
    assert_eq!(
        check(&wrong_key),
        BTreeSet::from([at(codes::CACHE_ORIGIN, "/cache/hit/actionKey")])
    );

    let mut cached_failure = exhausted;
    cached_failure.resources.cpu_millis = 1;
    cached_failure.cache = CacheOrigin::Hit { action_key: key };
    assert_eq!(
        check(&cached_failure),
        BTreeSet::from([at(codes::CACHE_ORIGIN, "/cache")]),
        "timeouts and exhaustion never become cache entries"
    );

    let container = admitted("container");
    let thumbnail = invocation("container");
    let mut uncacheable = receipt("container");
    uncacheable.cache = CacheOrigin::Hit {
        action_key: thumbnail.action_key(&container.manifest).expect("key"),
    };
    assert_eq!(
        found(&check_function_receipt(
            &uncacheable,
            &thumbnail,
            &container
        )),
        BTreeSet::from([at(codes::CACHE_ORIGIN, "/cache")]),
        "an unqualified container result is never served from the cache"
    );
}

/// Hashing NFC-normalizes text, so a decomposed string would share an
/// identity with its composed form: admission refuses it in every record.
#[test]
fn function_admission_refuses_non_nfc_text() {
    let mut decomposed = manifest("wasm");
    decomposed.implementation.entry_point = "classify\u{e9}".to_owned();
    assert_eq!(
        manifest_findings(&decomposed),
        [],
        "composed text is canonical"
    );
    decomposed.implementation.entry_point = "classifye\u{301}".to_owned();
    assert_eq!(
        found_codes(&manifest_findings(&decomposed)),
        only(codes::MANIFEST_NON_CANONICAL_TEXT)
    );

    let wasm = admitted("wasm");
    let mut input = invocation("wasm");
    input.inputs.insert(
        "messageText".to_owned(),
        RuntimeValue::String("cafe\u{301} au lait".to_owned()),
    );
    assert_eq!(
        found_codes(&check_function_invocation(&input, &wasm)),
        only(codes::INVOCATION_NON_CANONICAL_TEXT)
    );
    let mut key = invocation("wasm");
    key.inputs.insert(
        "note\u{301}".to_owned(),
        RuntimeValue::String("x".to_owned()),
    );
    assert_eq!(
        found_codes(&check_function_invocation(&key, &wasm)),
        only(codes::INVOCATION_NON_CANONICAL_TEXT)
    );

    let dispatched = invocation("wasm");
    let mut summary = receipt("wasm");
    if let FunctionOutcome::Success(success) = &mut summary.outcome {
        success.summary.insert(
            "intent".to_owned(),
            RuntimeValue::String("re\u{301}sume\u{301}".to_owned()),
        );
        success.output_manifest =
            output_manifest_digest(&success.outputs, &success.summary).expect("digest");
    }
    assert_eq!(
        found_codes(&check_function_receipt(&summary, &dispatched, &wasm)),
        only(codes::RECEIPT_NON_CANONICAL_TEXT)
    );
}

#[test]
fn function_admission_requires_named_placements_and_bounded_fuel() {
    let mut blank_placement = manifest("container");
    if let DeterminismProfile::HermeticContainer(evidence) = &mut blank_placement.determinism {
        evidence.qualified = true;
        evidence.golden_runs[0].placement = " ".to_owned();
    }
    assert_eq!(
        found_codes(&manifest_findings(&blank_placement)),
        BTreeSet::from([
            codes::MANIFEST_BLANK_VALUE.to_owned(),
            codes::MISSING_DETERMINISM_EVIDENCE.to_owned(),
        ]),
        "a blank placement is neither a placement nor a second one"
    );

    let wasm = admitted("wasm");
    let dispatched = invocation("wasm");
    for fuel in [None, Some(10_000_001)] {
        let mut metered = receipt("wasm");
        metered.resources.fuel = fuel;
        assert_eq!(
            found_codes(&check_function_receipt(&metered, &dispatched, &wasm)),
            only(codes::BOUND_EXCEEDED),
            "{fuel:?}"
        );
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

/// BUILTIN-NAMESPACE-NO-BYPASS: copied identities are data, never authority.
#[test]
fn builtin_namespace_no_bypass() {
    for id in [
        "norn.builtin.fixture",
        "norn.engine.fixture",
        "core.fixture",
    ] {
        let mut host = pinned_host();
        host.function_id = id.to_owned();
        host.runtime.id = "norn-kernel".into();
        host.implementation.locator = Some(format!(
            "{}/{}@{}",
            host.runtime.id, host.runtime.version, host.implementation.digest
        ));
        let decoded = decode_function_manifest(&serde_json::to_string(&host).expect("encode"))
            .expect("typed manifest");
        assert_eq!(
            found_codes(&manifest_findings(&decoded)),
            only(codes::AUTHORED_HOST),
            "{id}"
        );
    }
    let mut qualified = manifest("wasm");
    qualified.implementation.format = ImplementationFormat::Host;
    let findings = found_codes(&manifest_findings(&qualified));
    assert!(findings.contains(codes::AUTHORED_HOST));
    assert!(findings.contains(codes::PROFILE_MISMATCH));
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
