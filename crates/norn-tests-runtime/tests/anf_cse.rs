use std::collections::{BTreeMap, BTreeSet};

use norn_authoring::{EnvelopeOptions, v2};
use norn_checker::ifc::v2::admission::ProgramFacts;
use norn_checker::{EntityArtifactSetContext, check_artifact_set};
use norn_core::fuel::V2_RULE_FUEL;
use norn_core::{CoreEnv, EvalExit, ValidatedInputs, eval};
use norn_ir::v2::core::{Op, ReadPath, ReadSource, RulePayloadV3};
use norn_ir::{ArtifactEnvelope, PropertyId};
use norn_testkit::finite::check_property;
use serde_json::{Value, from_value, json};

use super::review_journey::{ResultOf, documents, installable};

const ACTION_WRITES: &str = "/payload/extensions/norn.v2~11.0.0/action/writes";

fn compile_and_check(
    source: &str,
) -> ResultOf<(Vec<ArtifactEnvelope>, Vec<norn_checker::Diagnostic>)> {
    let v2::Outcome::Ok(output) =
        v2::compile_source("/fixture.ts", source, &v2::Options::default())
            .map_err(|e| format!("{e:?}"))?
    else {
        return Err("fixture rejected".into());
    };
    let docs = v2::envelopes(
        &output,
        &EnvelopeOptions {
            source_path: "fixture.ts".to_owned(),
            ..EnvelopeOptions::default()
        },
    )?;
    let (_, artifacts, _) = installable(docs)?;
    let registry = BTreeSet::new();
    let context = EntityArtifactSetContext {
        registry: &registry,
        base: &[],
        tenant: None,
    };
    let diags = check_artifact_set(&artifacts, &context);
    Ok((artifacts, diags))
}

fn verify_count_recording(src: &str, base_envelopes: &[ArtifactEnvelope]) -> ResultOf<()> {
    let v2::Outcome::Ok(output) =
        v2::compile_source("/count_recording.ts", src, &v2::Options::default())
            .map_err(|e| format!("{e:?}"))?
    else {
        return Err("count_recording.ts failed to compile".into());
    };
    let docs = v2::envelopes(&output, &EnvelopeOptions::default())?;
    let artifacts: Vec<ArtifactEnvelope> = from_value(json!(docs))?;
    let registry = BTreeSet::new();
    let context = EntityArtifactSetContext {
        registry: &registry,
        base: base_envelopes,
        tenant: None,
    };
    let diags = check_artifact_set(&artifacts, &context);
    let count_errors: Vec<_> = diags
        .iter()
        .filter(|d| d.is_error() && d.code.as_str().starts_with("v2.count"))
        .collect();
    assert!(
        count_errors.is_empty(),
        "unexpected count evidence errors under CSE: {count_errors:#?}"
    );
    Ok(())
}

#[test]
fn count_recording_fixture_admits_cleanly_under_cross_block_cse() {
    let src = include_str!("../../norn-cli/tests/fixtures/v2/count_recording.ts");
    let base_docs: Vec<Value> = [
        include_str!("../../../registry/packs/rea/artifacts/core.Process.interface.json"),
        include_str!("../../../registry/packs/canon/artifacts/canon.Catalog.interface.json"),
        include_str!("../../../registry/packs/data/artifacts/data.Observation.interface.json"),
    ]
    .iter()
    .filter_map(|raw| serde_json::from_str::<Value>(raw).ok())
    .collect();
    let base_envelopes: Vec<ArtifactEnvelope> = from_value(json!(base_docs)).unwrap_or_default();

    check_property([0_u8], |_| {
        let outcome = verify_count_recording(src, &base_envelopes);
        assert!(outcome.is_ok(), "{outcome:?}");
    });
}

fn verify_marked_ternary(src: &str) -> ResultOf<()> {
    let (_, diags) = compile_and_check(src)?;
    let errors: Vec<_> = diags.iter().filter(|d| d.is_error()).collect();
    assert!(
        errors.is_empty(),
        "expected marked ternary admission: {errors:#?}"
    );
    let v2::Outcome::Ok(output) = v2::compile_source("/vault.ts", src, &v2::Options::default())
        .map_err(|e| format!("{e:?}"))?
    else {
        return Err("vault.ts failed to compile".into());
    };
    let total_reads: usize = output
        .core_programs
        .iter()
        .filter(|(id, _)| id.contains("total"))
        .map(|(_, p)| {
            p.body
                .lets
                .iter()
                .filter(|l| matches!(l.op, Op::Read { .. }))
                .count()
        })
        .sum();
    assert_eq!(total_reads, 1);
    Ok(())
}

#[test]
fn marked_ternary_guard_narrowing_admits_and_deduplicates_shared_reads() {
    let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const vault = Norn.domain({ namespace: "vault", version: "1.0.0", scope: ["org", "environment"], access: "vault.ops" })
export const Box = Norn.object(vault, {
  name: "Box",
  implements: ["core.Document"],
  properties: {
    level: T.protected("vault.private", T.int({ lo: 0, hi: 100 })),
    total: T.int({ lo: 0, hi: 200 }),
  },
})
export const adjust = Norn.action(vault, {
  id: "adjust",
  pins: { item: Box },
  input: { delta: T.int({ lo: 0, hi: 100 }) },
  decide: (ctx) => {
    const left = ctx.item.level - ctx.input.delta
    return {
      write: {
        item: {
          level: left >= 0 ? left : 0,
          total: ctx.item.total + ctx.item.total,
        },
      },
    }
  },
})
export const ops = Norn.access(vault, {
  id: "ops",
  grants: { clerk: [adjust] },
  reveal: { clerk: ["vault.private"] },
})"#;

    check_property([0_u8], |_| {
        let outcome = verify_marked_ternary(src);
        assert!(outcome.is_ok(), "{outcome:?}");
    });
}

fn verify_cse_eval(src: &str, a: i64, b: i64) -> ResultOf<()> {
    let docs = documents(src)?;
    let rule_val = docs
        .iter()
        .find_map(|doc| doc.pointer(ACTION_WRITES).and_then(Value::as_array))
        .and_then(|writes| writes.first())
        .and_then(|w| w.get("rule"))
        .ok_or("missing write rule")?;
    let rule: RulePayloadV3 = from_value(rule_val.clone())?;
    let aliases = rule
        .slice
        .iter()
        .map(|entry| (entry.name.clone(), ReadSource::Snapshot))
        .collect();
    let facts = ProgramFacts::admit_rule(
        &rule,
        &CoreEnv {
            aliases,
            budget: V2_RULE_FUEL,
        },
    )?;
    let core = facts.admitted();

    let read_a = ReadPath {
        alias: "m".to_owned(),
        hops: Vec::new(),
        property: PropertyId("a".to_owned()),
    };
    let read_b = ReadPath {
        alias: "m".to_owned(),
        hops: Vec::new(),
        property: PropertyId("b".to_owned()),
    };
    let mut reads = BTreeMap::new();
    reads.insert(read_a.clone(), norn_core::Value::Int(a));
    reads.insert(read_b.clone(), norn_core::Value::Int(b));
    let inputs = ValidatedInputs::new(core, Vec::new(), reads).map_err(|e| format!("{e:?}"))?;
    let report = eval(core, &inputs).map_err(|e| format!("{e:?}"))?;
    let expected = if a >= 0 {
        a.saturating_add(b).saturating_mul(2)
    } else {
        a
    };
    assert_eq!(
        report.exit,
        EvalExit::Value(norn_core::Value::Int(expected))
    );
    let footprint = report.executed_reads.as_ref();
    assert!(footprint.reads.contains(&read_a));
    assert!(footprint.reads.contains(&read_b));
    Ok(())
}

#[test]
fn cse_preserves_evaluation_results_and_footprints_across_repeated_reads() {
    let src = r#"import { Norn, T } from "@norn/authoring/v2"
export const calc = Norn.domain({ namespace: "calc", version: "1.0.0", scope: ["org", "environment"], access: "calc.ops" })
export const Meter = Norn.object(calc, {
  name: "Meter",
  implements: ["core.Document"],
  properties: {
    a: T.int({ lo: -50, hi: 50 }),
    b: T.int({ lo: -50, hi: 50 }),
    out: T.int({ lo: -200, hi: 200 }),
  },
})
export const compute = Norn.action(calc, {
  id: "compute",
  pins: { m: Meter },
  decide: (ctx) => {
    const sum = ctx.m.a + ctx.m.b
    const doubled = sum + sum
    return {
      write: {
        m: {
          out: ctx.m.a >= 0 ? doubled : sum - ctx.m.b,
        },
      },
    }
  },
})
export const ops = Norn.access(calc, { id: "ops", grants: { clerk: [compute] } })"#;

    let cases: [(i64, i64); 6] = [(-10, 5), (-1, -1), (0, 0), (10, 20), (25, -5), (50, 50)];
    check_property(cases, |(a, b)| {
        let outcome = verify_cse_eval(src, a, b);
        assert!(outcome.is_ok(), "{outcome:?}");
    });
}

fn verify_branch_refined_record(marked: bool) -> ResultOf<()> {
    let x_ty = if marked {
        r#"T.protected("calc.private", T.int({ lo: -10, hi: 10 }))"#
    } else {
        "T.int({ lo: -10, hi: 10 })"
    };
    let out_ty = if marked {
        r#"T.protected("calc.private", T.record({ prior: T.int({ lo: -9, hi: 11 }), clipped: T.int({ lo: 0, hi: 11 }) }))"#
    } else {
        "T.record({ prior: T.int({ lo: -9, hi: 11 }), clipped: T.int({ lo: 0, hi: 11 }) })"
    };
    let src = format!(
        r#"import {{ E, Norn, T }} from "@norn/authoring/v2"
export const calc = Norn.domain({{ namespace: "calc", version: "1.0.0", scope: ["org", "environment"], access: "calc.ops" }})
export const Meter = Norn.object(calc, {{
  name: "Meter",
  implements: ["core.Document"],
  properties: {{
    x: {x_ty},
    pair: {out_ty},
  }},
}})
const PairTy = T.record({{ prior: T.int({{ lo: -9, hi: 11 }}), clipped: T.int({{ lo: 0, hi: 11 }}) }})
export const record = Norn.action(calc, {{
  id: "record",
  pins: {{ m: Meter }},
  decide: (ctx) => ({{
    write: {{
      m: {{
        pair: E.record(PairTy, {{
          prior: ctx.m.x + 1,
          clipped: ctx.m.x >= 0 ? ctx.m.x + 1 : 0,
        }}),
      }},
    }},
  }}),
}})
export const ops = Norn.access(calc, {{
  id: "ops",
  grants: {{ clerk: [record] }},
  reveal: {{ clerk: ["calc.private"] }},
}})"#
    );
    let (_, diags) = compile_and_check(&src)?;
    let errors: Vec<_> = diags.iter().filter(|d| d.is_error()).collect();
    assert!(
        errors.is_empty(),
        "expected total branch-refined record admission (marked={marked}): {errors:#?}"
    );
    let docs = documents(&src)?;
    let rule_val = docs
        .iter()
        .find_map(|doc| doc.pointer(ACTION_WRITES).and_then(Value::as_array))
        .and_then(|writes| writes.first())
        .and_then(|w| w.get("rule"))
        .ok_or("missing write rule")?;
    let rule: RulePayloadV3 = from_value(rule_val.clone())?;
    let aliases = rule
        .slice
        .iter()
        .map(|entry| (entry.name.clone(), ReadSource::Snapshot))
        .collect();
    let facts = ProgramFacts::admit_rule(
        &rule,
        &CoreEnv {
            aliases,
            budget: V2_RULE_FUEL,
        },
    )?;
    assert!(
        facts.total(),
        "expected branch-refined record rule to stay total"
    );
    Ok(())
}

#[test]
fn cse_preserves_branch_sensitive_range_refinement_and_totality() {
    check_property([false, true], |marked| {
        let outcome = verify_branch_refined_record(marked);
        assert!(outcome.is_ok(), "{outcome:?}");
    });
}
