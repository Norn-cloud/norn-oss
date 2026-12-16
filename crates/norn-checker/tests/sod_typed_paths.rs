#![doc = " Typed separation-of-duties (`SoD`) Ring-0 checker admission and `RED-TEAM-1`"]
#![doc = " soundness tests covering `AC1`–`AC4` and bypass regressions (`3a`–`3d`, `4a`–`4b`)."]

use std::collections::BTreeSet;
use std::error::Error;

use norn_checker::red_team::{RED_TEAM_SELF_RATIFIABLE_TRANSITION, analyze_red_team};
use norn_checker::{
    CounterexampleWitness, Diagnostic, DiagnosticSeverity, EntityArtifactSetContext,
    check_artifact_set, decode_artifact_json,
};
use norn_ir::ArtifactEnvelope;
use serde::Deserialize;
use serde_json::{Value, json};

type TestResult = Result<(), Box<dyn Error>>;

const EXT: &str = "norn.v2~11.0.0";
const PAYMENT_FIX: &str = include_str!("fixtures/sod/payment_base.json");
const TWO_OBJECT_FIX: &str = include_str!("fixtures/sod/two_object_base.json");
const CREDENTIAL_FIX: &str = include_str!("fixtures/sod/credential_base.json");
const CASES_FIX: &str = include_str!("fixtures/sod/cases.json");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CaseSpec {
    name: String,
    action_id: String,
    object_type: Option<String>,
    class: String,
    needle: String,
    witness: bool,
    ops: Vec<Value>,
}

fn decode_pack(raw: &[Value]) -> Result<Vec<ArtifactEnvelope>, Box<dyn Error>> {
    raw.iter()
        .map(|item| decode_artifact_json(item).map_err(|d| format!("{d:?}").into()))
        .collect()
}

fn check_set(artifacts: &[ArtifactEnvelope]) -> Vec<Diagnostic> {
    let registry = BTreeSet::new();
    let ctx = EntityArtifactSetContext {
        registry: &registry,
        base: &[],
        tenant: None,
    };
    check_artifact_set(artifacts, &ctx)
        .into_iter()
        .filter(Diagnostic::is_error)
        .collect()
}

fn set_ptr(doc: &mut Value, ptr: &str, val: Value) -> TestResult {
    *doc.pointer_mut(ptr)
        .ok_or_else(|| format!("missing ptr `{ptr}`"))? = val;
    Ok(())
}

fn apply_ops(raw: &mut Vec<Value>, ops: &[Value]) -> TestResult {
    for op in ops {
        let kind = op.get("op").and_then(Value::as_str).ok_or("op")?;
        if kind == "clone_action" {
            let src = op.get("src").and_then(Value::as_str).ok_or("src")?;
            let id = op.get("id").and_then(Value::as_str).ok_or("id")?;
            let nm = op.get("name").and_then(Value::as_str).ok_or("name")?;
            let mut act = raw
                .iter()
                .find(|a| a.get("artifactId").and_then(Value::as_str) == Some(src))
                .ok_or("missing src")?
                .clone();
            set_ptr(&mut act, "/artifactId", json!(format!("{id}.action")))?;
            set_ptr(&mut act, "/name", json!(nm))?;
            set_ptr(&mut act, "/payload/actionId", json!(id))?;
            set_ptr(
                &mut act,
                &format!("/payload/extensions/{EXT}/action/contract/actionId"),
                json!(id),
            )?;
            raw.push(act);
            continue;
        }
        let art_id = op.get("art").and_then(Value::as_str).ok_or("art")?;
        let ptr = op.get("ptr").and_then(Value::as_str).ok_or("ptr")?;
        let slot = raw
            .iter_mut()
            .find(|a| a.get("artifactId").and_then(Value::as_str) == Some(art_id))
            .ok_or_else(|| format!("missing art `{art_id}`"))?
            .pointer_mut(ptr)
            .ok_or_else(|| format!("missing ptr `{ptr}` on `{art_id}`"))?;
        match kind {
            "set" => *slot = op.get("val").ok_or("val")?.clone(),
            "push" => slot
                .as_array_mut()
                .ok_or("arr")?
                .push(op.get("val").ok_or("val")?.clone()),
            "pop" => {
                slot.as_array_mut().ok_or("arr")?.pop();
            }
            "remove_idx" => {
                let idx = usize::try_from(op.get("idx").and_then(Value::as_u64).ok_or("idx")?)?;
                slot.as_array_mut().ok_or("arr")?.remove(idx);
            }
            "remove_key" => {
                let key = op.get("key").and_then(Value::as_str).ok_or("key")?;
                slot.as_object_mut().ok_or("obj")?.remove(key);
            }
            "insert_key" => {
                let key = op.get("key").and_then(Value::as_str).ok_or("key")?;
                let val = op.get("val").ok_or("val")?.clone();
                slot.as_object_mut()
                    .ok_or("obj")?
                    .insert(key.to_owned(), val);
            }
            other => return Err(format!("unknown op `{other}`").into()),
        }
    }
    Ok(())
}

fn assert_rejection(case: &CaseSpec, raw: &[Value]) -> TestResult {
    let artifacts = decode_pack(raw)?;
    let report = analyze_red_team(&artifacts);
    let finding = report
        .self_ratifiable_transitions
        .iter()
        .find(|f| {
            f.action_id == case.action_id
                && case
                    .object_type
                    .as_deref()
                    .is_none_or(|t| f.object_type == t)
        })
        .ok_or_else(|| {
            format!(
                "{}: no finding on {}: {report:#?}",
                case.name, case.action_id
            )
        })?;
    assert_eq!(
        finding.classification.as_str(),
        case.class,
        "{}: {finding:#?}",
        case.name
    );
    assert!(
        finding.reason.contains(case.needle.as_str()),
        "{}: `{}` missing `{}`",
        case.name,
        finding.reason,
        case.needle
    );
    if case.witness {
        let diags = check_set(&artifacts);
        let want_id = format!("{}.action", case.action_id);
        let sod_diag = diags
            .iter()
            .find(|d| {
                d.code.as_str() == RED_TEAM_SELF_RATIFIABLE_TRANSITION
                    && d.artifact_id.as_deref() == Some(want_id.as_str())
            })
            .ok_or_else(|| format!("{}: missing admission error: {diags:?}", case.name))?;
        assert_eq!(sod_diag.severity, DiagnosticSeverity::Error);
        let witness = sod_diag.witness.as_ref().ok_or("missing witness")?;
        let Some(CounterexampleWitness::SeparationOfDuties { classification, .. }) =
            witness.counterexample.as_deref()
        else {
            return Err(format!("{}: wrong witness", case.name).into());
        };
        assert_eq!(classification, &case.class, "{}", case.name);
        assert_eq!(
            witness
                .to_json()
                .pointer("/counterexample/classification")
                .and_then(Value::as_str),
            Some(case.class.as_str())
        );
    }
    Ok(())
}

#[test]
fn typed_sod_packs_admit_and_reject_bypasses() {
    crate::checker_fixture::hegel(1, |tc| {
        let _seed = tc.draw(norn_testkit::hegel::generators::booleans());
        let run = || -> TestResult {
            let grouped: std::collections::BTreeMap<String, Vec<CaseSpec>> =
                serde_json::from_str(CASES_FIX)?;
            for (group, fixture) in [
                ("payment", PAYMENT_FIX),
                ("two_object", TWO_OBJECT_FIX),
                ("credential", CREDENTIAL_FIX),
            ] {
                let base: Vec<Value> = serde_json::from_str(fixture)?;
                let artifacts = decode_pack(&base)?;
                let errors = check_set(&artifacts);
                assert!(errors.is_empty(), "{group}: unexpected errors: {errors:#?}");
                let report = analyze_red_team(&artifacts);
                assert!(
                    report.is_complete() && report.self_ratifiable_transitions.is_empty(),
                    "{group}: unexpected red-team findings: {report:#?}"
                );
                let cases = grouped
                    .get(group)
                    .filter(|c| !c.is_empty())
                    .ok_or("missing group")?;
                for case in cases {
                    let mut raw = base.clone();
                    apply_ops(&mut raw, &case.ops)?;
                    assert_rejection(case, &raw)?;
                }
            }
            Ok(())
        };
        let outcome = run();
        assert!(outcome.is_ok(), "{outcome:?}");
    });
}
