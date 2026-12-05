//! Regression tests for bounded compilation, canonicalization failure
//! propagation, and escaped-byte budgeting.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use norn_authoring::{
    AuthoringProgram, BoundedVfs, CompilerLimits, DefinitionsCompileOptions,
    DefinitionsCompileOutcome, EnvelopeOptions, PINNED_EFFECT_DIST_PREFIX, Profile, ProfileChecker,
    ValueSchemasCompileOutcome, canonical_json, compile_definitions_program,
    compile_definitions_vfs, compile_value_schemas_program,
};

use super::{STANDALONE_DEFS_TS, demo_scope, mount_pinned_packages};

#[test]
fn regression_schema_dag_refuses_without_oom() -> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let checker = ProfileChecker::new(profile.clone());
    let (_, mut vfs) = mount_pinned_packages(&profile)?;

    let mut dag_src = String::from(
        "import { Schema } from \"effect\"\nexport const S0 = Schema.Struct({ v: Schema.String })\n",
    );
    for i in 1_usize..=25 {
        let prev = i.saturating_sub(1);
        writeln!(
            dag_src,
            "export const S{i} = Schema.Struct({{ a: S{prev}, b: S{prev} }})"
        )?;
    }

    let dag_p = "/reg/dag.ts";
    vfs.add_file(dag_p, dag_src)?;
    let program = AuthoringProgram::new(vfs, &[dag_p], profile)?
        .with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);

    let ValueSchemasCompileOutcome::Err { diagnostics } =
        compile_value_schemas_program(&checker, &program, dag_p, CompilerLimits::default())?
    else {
        return Err("expected 25-step schema DAG to refuse without OOM".into());
    };
    assert!(
        diagnostics.iter().any(|d| d.code == "NORN-FLOW-UNBOUNDED"),
        "expected NORN-FLOW-UNBOUNDED for schema DAG, got: {diagnostics:?}"
    );
    Ok(())
}

#[test]
fn regression_decision_callback_iterative_and_branch_bounds()
-> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let checker = ProfileChecker::new(profile.clone());
    let (_, mut vfs) = mount_pinned_packages(&profile)?;

    let mut flat_src = String::from(
        "import { Schema } from \"effect\"\nimport { Norn } from \"@norn/authoring\"\n\
export const Flat = Norn.decision({ id: \"demo.rule.flat\", title: \"Flat\", version: \"1.0.0\", \
contract: \"sub_decision\", scopeRequired: [\"orgId\"], \
input: Schema.Struct({ x: Schema.Int }), output: Schema.Struct({ y: Schema.Int }) }, input => {\n\
  const v0 = input.x\n",
    );
    for i in 1_usize..150 {
        let prev = i.saturating_sub(1);
        writeln!(flat_src, "  const v{i} = v{prev}")?;
    }
    flat_src.push_str("  return { y: v149 }\n})\n");

    let mut branch_src = String::from(
        "import { Schema } from \"effect\"\nimport { Norn } from \"@norn/authoring\"\n\
export const Deep = Norn.decision({ id: \"demo.rule.deep\", title: \"Deep\", version: \"1.0.0\", \
contract: \"sub_decision\", scopeRequired: [\"orgId\"], \
input: Schema.Struct({ x: Schema.Int }), output: Schema.Struct({ y: Schema.Int }) }, input => {\n",
    );
    for i in 0_usize..12 {
        writeln!(
            branch_src,
            "  if (input.x > {i}) {{ const b{i} = 1 }} else {{ const b{i} = 0 }}"
        )?;
    }
    branch_src.push_str("  return { y: input.x }\n})\n");

    let (flat_p, branch_p) = ("/reg/flat.ts", "/reg/branch.ts");
    vfs.add_file(flat_p, flat_src)?;
    vfs.add_file(branch_p, branch_src)?;
    let program = AuthoringProgram::new(vfs, &[flat_p, branch_p], profile)?
        .with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);

    let flat_out = compile_definitions_program(&checker, &program, &[flat_p], |_| {
        DefinitionsCompileOptions {
            envelope: EnvelopeOptions {
                scope: demo_scope(),
                source_path: "reg/flat.ts".to_owned(),
                registry_package_path: None,
            },
            ..DefinitionsCompileOptions::default()
        }
    })?;
    assert!(
        matches!(flat_out.first(), Some(DefinitionsCompileOutcome::Ok(_))),
        "expected 150 flat const bindings to compile, got: {flat_out:?}"
    );

    let branch_out = compile_definitions_program(&checker, &program, &[branch_p], |_| {
        DefinitionsCompileOptions {
            envelope: EnvelopeOptions {
                scope: demo_scope(),
                source_path: "reg/branch.ts".to_owned(),
                registry_package_path: None,
            },
            ..DefinitionsCompileOptions::default()
        }
    })?;
    let Some(DefinitionsCompileOutcome::Err { diagnostics }) = branch_out.first() else {
        return Err("expected exponential decision branches to fail closed".into());
    };
    assert!(
        diagnostics.iter().any(|d| d.code == "NORN-FLOW-UNBOUNDED"),
        "expected NORN-FLOW-UNBOUNDED for branch fanout, got: {diagnostics:?}"
    );
    Ok(())
}

#[test]
fn regression_literal_budget_proto_and_escape_cap() -> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let checker = ProfileChecker::new(profile);

    let big = "x".repeat(4_096);
    let huge_src = format!(
        "import {{ Norn }} from \"@norn/authoring\"\nconst BIG = \"{big}\"\n\
export const Huge = Norn.setting({{ id: \"demo.setting.huge\", title: \"Huge\", version: \"1.0.0\", \
settingKey: \"demo.huge\", valueType: \"json\", value: [BIG, BIG, BIG, BIG, BIG, BIG], \
effectiveFrom: \"2026-01-01T00:00:00Z\", review: {{ state: \"active\" }}, scopeRequired: [\"orgId\"] }})\n"
    );
    let proto_labels = "import { Norn } from \"@norn/authoring\"\n\
export const BadLabels = Norn.labels({ id: \"demo.bad.labels\", title: \"Bad\", version: \"1.0.0\", \
actions: { \"demo.act\": { label: { \"__proto__\": \"bad\" } } } })\n";

    let mut vfs = BoundedVfs::default();
    vfs.add_file("/r/huge.ts", huge_src)?;
    vfs.add_file("/r/proto_labels.ts", proto_labels)?;
    vfs.add_file("/r/ok.ts", STANDALONE_DEFS_TS)?;
    let out = compile_definitions_vfs(
        &checker,
        vfs,
        &["/r/huge.ts", "/r/proto_labels.ts", "/r/ok.ts"],
        None,
        |file| {
            let scope = if file == "/r/ok.ts" {
                BTreeMap::from([("__proto__".to_owned(), "bad".to_owned())])
            } else {
                demo_scope()
            };
            DefinitionsCompileOptions {
                envelope: EnvelopeOptions {
                    scope,
                    source_path: file.trim_start_matches('/').to_owned(),
                    registry_package_path: None,
                },
                limits: CompilerLimits {
                    max_output_bytes: 12_000,
                    ..CompilerLimits::default()
                },
                ..DefinitionsCompileOptions::default()
            }
        },
    )?;
    for (idx, expected_code) in [
        (0_usize, "NORN-FLOW-UNBOUNDED"),
        (1, "NORN-FLOW-LITERAL"),
        (2, "NORN-FLOW-LITERAL"),
    ] {
        let Some(DefinitionsCompileOutcome::Err { diagnostics }) = out.get(idx) else {
            return Err(format!("case {idx} unexpectedly compiled").into());
        };
        assert!(
            diagnostics.iter().any(|d| d.code == expected_code),
            "case {idx} expected {expected_code}, got: {diagnostics:?}"
        );
    }

    let ctrl = "\\u0000".repeat(500);
    let esc_src = format!(
        "import {{ Norn }} from \"@norn/authoring\"\n\
export const Esc = Norn.setting({{ id: \"demo.setting.esc\", title: \"Esc\", version: \"1.0.0\", \
settingKey: \"demo.esc\", valueType: \"json\", value: \"{ctrl}\", \
effectiveFrom: \"2026-01-01T00:00:00Z\", review: {{ state: \"active\" }}, scopeRequired: [\"orgId\"] }})\n"
    );
    let mut esc_vfs = BoundedVfs::default();
    esc_vfs.add_file("/r/esc.ts", esc_src)?;
    let esc_out = compile_definitions_vfs(&checker, esc_vfs, &["/r/esc.ts"], None, |_| {
        DefinitionsCompileOptions {
            envelope: EnvelopeOptions {
                scope: demo_scope(),
                source_path: "r/esc.ts".to_owned(),
                registry_package_path: None,
            },
            limits: CompilerLimits {
                max_output_bytes: 1_500,
                ..CompilerLimits::default()
            },
            ..DefinitionsCompileOptions::default()
        }
    })?;
    let Some(DefinitionsCompileOutcome::Err { diagnostics }) = esc_out.first() else {
        return Err("expected control-heavy string to trip escaped-byte budget".into());
    };
    assert!(
        diagnostics.iter().any(|d| d.code == "NORN-FLOW-UNBOUNDED"),
        "expected NORN-FLOW-UNBOUNDED for escaped string cap, got: {diagnostics:?}"
    );
    Ok(())
}

#[test]
fn regression_schema_preflight_charges_expanded_enum_bytes()
-> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let checker = ProfileChecker::new(profile.clone());
    let (_, mut vfs) = mount_pinned_packages(&profile)?;

    let big_lit = "a".repeat(2_048);
    let mut schema_src = format!(
        "import {{ Schema }} from \"effect\"\n\
const BigEnum = Schema.Literal(\"{big_lit}\")\n\
export const Wide = Schema.Struct({{\n"
    );
    for i in 0_usize..20 {
        writeln!(schema_src, "  f{i}: BigEnum,")?;
    }
    schema_src.push_str("})\n");

    let mut entity_src = format!(
        "import {{ Schema }} from \"effect\"\nimport {{ Norn }} from \"@norn/authoring\"\n\
const BigEnum = Schema.Literal(\"{big_lit}\")\n\
export const WideType = Norn.type({{ name: \"demo.Wide\", title: \"Wide\", version: \"1.0.0\", \
properties: Schema.Struct({{\n"
    );
    for i in 0_usize..20 {
        writeln!(entity_src, "  f{i}: BigEnum,")?;
    }
    entity_src.push_str("}) })\n");

    let (schema_p, entity_p) = ("/reg/enum_bytes.ts", "/reg/enum_entity.ts");
    vfs.add_file(schema_p, schema_src)?;
    vfs.add_file(entity_p, entity_src)?;
    let program = AuthoringProgram::new(vfs, &[schema_p, entity_p], profile)?
        .with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);

    let tight = CompilerLimits {
        max_output_bytes: 16_000,
        ..CompilerLimits::default()
    };
    let ValueSchemasCompileOutcome::Err { diagnostics } =
        compile_value_schemas_program(&checker, &program, schema_p, tight)?
    else {
        return Err("expected shared large enum schema to refuse in preflight".into());
    };
    assert!(
        diagnostics.iter().any(|d| d.code == "NORN-FLOW-UNBOUNDED"),
        "expected NORN-FLOW-UNBOUNDED for schema enum bytes, got: {diagnostics:?}"
    );

    let entity_out = compile_definitions_program(&checker, &program, &[entity_p], |_| {
        DefinitionsCompileOptions {
            envelope: EnvelopeOptions {
                scope: demo_scope(),
                source_path: "reg/enum_entity.ts".to_owned(),
                registry_package_path: None,
            },
            limits: tight,
            ..DefinitionsCompileOptions::default()
        }
    })?;
    let Some(DefinitionsCompileOutcome::Err { diagnostics }) = entity_out.first() else {
        return Err("expected shared large enum entity properties to refuse in preflight".into());
    };
    assert!(
        diagnostics.iter().any(|d| d.code == "NORN-FLOW-UNBOUNDED"),
        "expected NORN-FLOW-UNBOUNDED for entity enum bytes, got: {diagnostics:?}"
    );
    Ok(())
}

#[test]
fn regression_decision_flat_if_return_chain_linear_and_bounded()
-> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let checker = ProfileChecker::new(profile.clone());
    let (_, mut vfs) = mount_pinned_packages(&profile)?;

    let mut ok_src = String::from(
        "import { Schema } from \"effect\"\nimport { Norn } from \"@norn/authoring\"\n\
export const ChainOk = Norn.decision({ id: \"demo.rule.chain_ok\", title: \"Chain\", version: \"1.0.0\", \
contract: \"sub_decision\", scopeRequired: [\"orgId\"], \
input: Schema.Struct({ x: Schema.Int }), output: Schema.Struct({ y: Schema.Int }) }, input => {\n",
    );
    for i in 0_usize..60 {
        writeln!(ok_src, "  if (input.x > {i}) return {{ y: {i} }}")?;
    }
    ok_src.push_str("  return { y: 0 }\n})\n");

    let mut over_src = String::from(
        "import { Schema } from \"effect\"\nimport { Norn } from \"@norn/authoring\"\n\
export const ChainOver = Norn.decision({ id: \"demo.rule.chain_over\", title: \"ChainOver\", version: \"1.0.0\", \
contract: \"sub_decision\", scopeRequired: [\"orgId\"], \
input: Schema.Struct({ x: Schema.Int }), output: Schema.Struct({ y: Schema.Int }) }, input => {\n",
    );
    for i in 0_usize..80 {
        writeln!(over_src, "  if (input.x > {i}) return {{ y: {i} }}")?;
    }
    over_src.push_str("  return { y: 0 }\n})\n");

    let (ok_p, over_p) = ("/reg/chain_ok.ts", "/reg/chain_over.ts");
    vfs.add_file(ok_p, ok_src)?;
    vfs.add_file(over_p, over_src)?;
    let program = AuthoringProgram::new(vfs, &[ok_p, over_p], profile)?
        .with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);

    let ok_out =
        compile_definitions_program(&checker, &program, &[ok_p], |_| DefinitionsCompileOptions {
            envelope: EnvelopeOptions {
                scope: demo_scope(),
                source_path: "reg/chain_ok.ts".to_owned(),
                registry_package_path: None,
            },
            ..DefinitionsCompileOptions::default()
        })?;
    assert!(
        matches!(ok_out.first(), Some(DefinitionsCompileOutcome::Ok(_))),
        "expected 60-branch flat if-return chain to compile within budget, got: {ok_out:?}"
    );

    let over_out = compile_definitions_program(&checker, &program, &[over_p], |_| {
        DefinitionsCompileOptions {
            envelope: EnvelopeOptions {
                scope: demo_scope(),
                source_path: "reg/chain_over.ts".to_owned(),
                registry_package_path: None,
            },
            limits: CompilerLimits {
                max_expansion_work: 1_000,
                ..CompilerLimits::default()
            },
            ..DefinitionsCompileOptions::default()
        }
    })?;
    let Some(DefinitionsCompileOutcome::Err { diagnostics }) = over_out.first() else {
        return Err("expected 80-branch flat if-return chain to trip work budget".into());
    };
    assert!(
        diagnostics.iter().any(|d| d.code == "NORN-FLOW-UNBOUNDED"),
        "expected NORN-FLOW-UNBOUNDED for flat if-return chain, got: {diagnostics:?}"
    );
    Ok(())
}

#[test]
fn regression_literal_streaming_budget_for_objects_and_arrays()
-> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let checker = ProfileChecker::new(profile);

    let key_pad = "k".repeat(64);
    let mut obj_src = String::from("import { Norn } from \"@norn/authoring\"\nconst OBJ = {\n");
    for i in 0_usize..120 {
        writeln!(obj_src, "  \"{key_pad}_{i}\": 1,")?;
    }
    obj_src.push_str(
        "}\nexport const ObjLit = Norn.setting({ id: \"demo.setting.obj_lit\", title: \"Obj\", version: \"1.0.0\", \
settingKey: \"demo.obj\", valueType: \"json\", value: [OBJ, OBJ, OBJ], \
effectiveFrom: \"2026-01-01T00:00:00Z\", review: { state: \"active\" }, scopeRequired: [\"orgId\"] })\n",
    );

    let mut arr_src = String::from("import { Norn } from \"@norn/authoring\"\nconst ARR = [");
    for i in 0_usize..200 {
        if i > 0 {
            arr_src.push_str(", ");
        }
        arr_src.push('1');
    }
    arr_src.push_str(
        "]\nexport const ArrLit = Norn.setting({ id: \"demo.setting.arr_lit\", title: \"Arr\", version: \"1.0.0\", \
settingKey: \"demo.arr\", valueType: \"json\", value: ARR, \
effectiveFrom: \"2026-01-01T00:00:00Z\", review: { state: \"active\" }, scopeRequired: [\"orgId\"] })\n",
    );

    let mut vfs = BoundedVfs::default();
    vfs.add_file("/r/obj_lit.ts", obj_src)?;
    vfs.add_file("/r/arr_lit.ts", arr_src)?;
    let out = compile_definitions_vfs(
        &checker,
        vfs,
        &["/r/obj_lit.ts", "/r/arr_lit.ts"],
        None,
        |file| DefinitionsCompileOptions {
            envelope: EnvelopeOptions {
                scope: demo_scope(),
                source_path: file.trim_start_matches('/').to_owned(),
                registry_package_path: None,
            },
            limits: if file == "/r/obj_lit.ts" {
                CompilerLimits {
                    max_output_bytes: 4_000,
                    ..CompilerLimits::default()
                }
            } else {
                CompilerLimits {
                    max_expansion_work: 150,
                    ..CompilerLimits::default()
                }
            },
            ..DefinitionsCompileOptions::default()
        },
    )?;
    for idx in 0_usize..2 {
        let Some(DefinitionsCompileOutcome::Err { diagnostics }) = out.get(idx) else {
            return Err(format!("literal case {idx} unexpectedly compiled").into());
        };
        assert!(
            diagnostics.iter().any(|d| d.code == "NORN-FLOW-UNBOUNDED"),
            "literal case {idx} expected NORN-FLOW-UNBOUNDED, got: {diagnostics:?}"
        );
    }
    Ok(())
}

#[test]
fn regression_decision_large_predicate_clone_work_bounded() -> Result<(), Box<dyn std::error::Error>>
{
    let profile = Profile::load()?;
    let checker = ProfileChecker::new(profile.clone());
    let (_, mut vfs) = mount_pinned_packages(&profile)?;

    let mut big_pred_src = String::from(
        "import { Schema } from \"effect\"\nimport { Norn } from \"@norn/authoring\"\n\
export const BigPred = Norn.decision({ id: \"demo.rule.big_pred\", title: \"BigPred\", version: \"1.0.0\", \
contract: \"sub_decision\", scopeRequired: [\"orgId\"], \
input: Schema.Struct({ x: Schema.Int }), output: Schema.Struct({ y: Schema.Int }) }, input => {\n\
  const p = input.x > 1 || input.x > 2 || input.x > 3 || input.x > 4 || input.x > 5 || input.x > 6 || input.x > 7 || input.x > 8\n",
    );
    for i in 0_usize..20 {
        writeln!(
            big_pred_src,
            "  if (p && input.x > {i}) return {{ y: {i} }}"
        )?;
    }
    big_pred_src.push_str("  return { y: 99 }\n})\n");

    let path = "/reg/big_pred.ts";
    vfs.add_file(path, big_pred_src)?;
    let program = AuthoringProgram::new(vfs, &[path], profile)?
        .with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);
    let out =
        compile_definitions_program(&checker, &program, &[path], |_| DefinitionsCompileOptions {
            envelope: EnvelopeOptions {
                scope: demo_scope(),
                source_path: "reg/big_pred.ts".to_owned(),
                registry_package_path: None,
            },
            limits: CompilerLimits {
                max_expansion_work: 1_500,
                ..CompilerLimits::default()
            },
            ..DefinitionsCompileOptions::default()
        })?;

    let Some(DefinitionsCompileOutcome::Err { diagnostics }) = out.first() else {
        return Err("expected large-predicate conjunction chain to trip clone-work budget".into());
    };
    assert!(
        diagnostics.iter().any(|d| d.code == "NORN-FLOW-UNBOUNDED"),
        "expected NORN-FLOW-UNBOUNDED for large-predicate clone work, got: {diagnostics:?}"
    );
    Ok(())
}

const PR_A_SRC: &str = r#"
import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const PayoutProps = Schema.Struct({
  id: Schema.String,
  payslip_id: Schema.String,
  generation: Schema.Int,
  stamped_at: Norn.timestamp("utc"),
  stamped_ms: Schema.Int,
  created_by: Schema.String,
  state: Schema.Literals(["requested", "failed"]),
})

export const Payout = Norn.type({
  name: "test.Payout",
  title: "Payout",
  version: "0.1.0",
  properties: PayoutProps,
  protected: ["created_by"],
  origins: { created_by: "actor", stamped_at: "clock", generation: "derived" },
  immutableAfterCreate: ["payslip_id"],
  identity: [{ name: "primary", properties: ["id"] }],
  defaults: { generation: 1, state: "requested" },
  lifecycles: [{
    property: "state",
    initial: ["requested"],
    transitions: [{ id: "retry", from: ["failed"], to: "requested" }],
  }],
})

const CreateInput = Schema.Struct({
  id: Schema.String,
  payslip_id: Schema.String,
  generation: Schema.Int,
  stamped_at: Norn.timestamp("utc"),
  stamped_ms: Schema.Int,
  created_by: Schema.String,
})

export const CreatePayout = Norn.action({
  id: "test.payout.create",
  title: "Create payout",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: CreateInput,
  output: Schema.Struct({ id: Schema.String }),
  fromCaller: ["created_by"],
  derive: [
    { field: "stamped_at", expression: Norn.commitTime(), inputRequired: false },
    { field: "stamped_ms", expression: Norn.commitTimeMillis(), inputRequired: false },
    { field: "generation", expression: Norn.expression(Schema.Struct({ id: Schema.String }), () => 1), inputRequired: false },
  ],
  writes: [{ type: Payout, change: "created" }],
  effect: { kind: "upsert_input_object", type: Payout, objectIdField: "id", writeMode: { kind: "create_only" } },
})

const RetryInput = Schema.Struct({ id: Schema.String, next_generation: Schema.Int })

export const RetryPayout = Norn.action({
  id: "test.payout.retry",
  title: "Retry payout",
  version: "0.1.0",
  scopeRequired: ["orgId", "environmentId"],
  idempotent: true,
  ledgered: true,
  input: RetryInput,
  output: Schema.Struct({ id: Schema.String }),
  slice: [{ name: "instruction", type: Payout, key: { property: { from: "input", property: "id" } } }],
  derive: [{
    field: "next_generation",
    expression: Norn.expression(
      Schema.Struct({ input: RetryInput, slice: Schema.Struct({ instruction: Schema.Struct({ generation: Schema.Int }) }) }),
      (ctx) => ctx.slice.instruction.generation + 1,
      { root: "context" },
    ),
    inputRequired: false,
  }],
  writes: [{ type: Payout, change: "modified" }],
  effect: {
    kind: "fire_transition",
    type: Payout,
    objectIdField: "id",
    lifecycle: "state",
    transition: "retry",
    setFields: { generation: "next_generation" },
  },
})

export const OrderedDecision = Norn.decision({
  id: "test.ordered.decide",
  title: "Ordered",
  version: "0.1.0",
  contract: "decide",
  scopeRequired: ["orgId", "environmentId"],
  input: Schema.Struct({ x: Schema.Int }),
  output: Schema.Struct({ facts: Schema.Array(Schema.Int), commands: Schema.Array(Schema.Int), timers: Schema.Array(Schema.Int) }),
}, () => ({ facts: [], commands: [], timers: [] }))
export const LedgerEntry = Norn.type({ name: "test.LedgerEntry", title: "Ledger", version: "0.1.0", immutable: true, properties: Schema.Struct({ id: Schema.String }), identity: ["id"] })
export const MutableNote = Norn.type({ name: "test.MutableNote", title: "Note", version: "0.1.0", immutable: false, properties: Schema.Struct({ id: Schema.String }), identity: ["id"] })
"#;

const UNQUALIFIED_LAW_SRC: &str = r#"
import { Schema } from "effect"
import { Norn } from "@norn/authoring"

export const Account = Norn.type({
  name: "Account",
  title: "Account",
  version: "0.1.0",
  properties: Schema.Struct({ id: Schema.String, balance: Schema.Int }),
  identity: [{ name: "primary", properties: ["id"] }],
})
export const law = Norn.law("solvent", { on: Account, must: (self) => self.balance >= 0, because: "x" })
"#;

fn find_artifact<'a>(
    artifacts: &'a [serde_json::Value],
    id: &str,
) -> Result<&'a serde_json::Value, Box<dyn std::error::Error>> {
    artifacts
        .iter()
        .find(|a| a.get("artifactId").and_then(serde_json::Value::as_str) == Some(id))
        .ok_or_else(|| format!("missing artifact {id}").into())
}

#[test]
fn regression_pr_a_authoring_outputs_order_and_unqualified_law_subject()
-> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let checker = ProfileChecker::new(profile.clone());
    let (_, mut vfs) = mount_pinned_packages(&profile)?;
    let (pr_a_path, law_path) = ("/reg/pr_a.ts", "/reg/unqualified_law.ts");
    vfs.add_file(pr_a_path, PR_A_SRC)?;
    vfs.add_file(law_path, UNQUALIFIED_LAW_SRC)?;
    let program = AuthoringProgram::new(vfs, &[pr_a_path, law_path], profile)?
        .with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);
    let out = compile_definitions_program(&checker, &program, &[pr_a_path, law_path], |file| {
        DefinitionsCompileOptions {
            envelope: EnvelopeOptions {
                scope: demo_scope(),
                source_path: file.trim_start_matches('/').to_owned(),
                registry_package_path: None,
            },
            ..DefinitionsCompileOptions::default()
        }
    })?;

    let Some(DefinitionsCompileOutcome::Ok(pr_a)) = out.first() else {
        return Err(format!("PR-A module failed: {:?}", out.first()).into());
    };
    let entity = find_artifact(&pr_a.artifacts, "test.Payout.entity")?;
    let props = entity
        .pointer("/payload/objectType/properties")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing properties")?;
    let prop = |id: &str, k: &str| {
        props
            .iter()
            .find(|p| p.get("id").and_then(serde_json::Value::as_str) == Some(id))
            .and_then(|p| p.get(k))
    };
    fn str_ptr<'a>(v: &'a serde_json::Value, p: &str) -> Option<&'a str> {
        v.pointer(p).and_then(serde_json::Value::as_str)
    }
    assert_eq!(
        (
            prop("created_by", "origin"),
            prop("stamped_at", "origin"),
            prop("payslip_id", "immutableAfterCreate"),
        ),
        (
            Some(&serde_json::json!("actor")),
            Some(&serde_json::json!("clock")),
            Some(&serde_json::json!(true)),
        )
    );
    for (id, want) in [
        ("test.Payout.entity", None),
        ("test.LedgerEntry.entity", Some(true)),
        ("test.MutableNote.entity", None),
    ] {
        let got = find_artifact(&pr_a.artifacts, id)?
            .pointer("/payload/objectType/immutable")
            .and_then(serde_json::Value::as_bool);
        assert_eq!(got, want, "{id}");
    }
    let create = find_artifact(&pr_a.artifacts, "test.payout.create.action")?;
    let retry = find_artifact(&pr_a.artifacts, "test.payout.retry.action")?;
    assert_eq!(
        (
            str_ptr(create, "/payload/derive/1/expression"),
            str_ptr(create, "/payload/derive/2/expression"),
            str_ptr(retry, "/payload/derive/0/expression"),
            str_ptr(retry, "/payload/effectProgram/setFields/generation"),
        ),
        (
            Some("clock.nowIso"),
            Some("clock.nowMillis"),
            Some("slice.instruction.generation + 1"),
            Some("next_generation"),
        )
    );

    let rule = find_artifact(&pr_a.artifacts, "test.ordered.decide.rule")?;
    let output_fields: Vec<&str> = rule
        .pointer("/payload/graph/nodes/1/content/outputs")
        .and_then(serde_json::Value::as_array)
        .ok_or("missing decision outputs")?
        .iter()
        .filter_map(|o| o.get("field").and_then(serde_json::Value::as_str))
        .collect();
    assert_eq!(output_fields, vec!["facts", "commands", "timers"]);

    let Some(DefinitionsCompileOutcome::Err { diagnostics }) = out.get(1) else {
        return Err("expected unqualified law subject to fail".into());
    };
    assert!(diagnostics.iter().any(|d| {
        d.message
            .contains("law subject \"Account\" is not a qualified type name")
    }));
    Ok(())
}

const DX_SUGAR_VERBOSE_SRC: &str = r#"import { Schema } from "effect"
import { Norn } from "@norn/authoring"
export const Warehouse = Norn.type({ name: "dx.Warehouse", title: "Warehouse", version: "0.1.0", properties: Schema.Struct({ id: Schema.String, status: Schema.Literals(["active", "closed"]), generation: Schema.Int }), identity: [{ name: "primary", properties: ["id"] }], defaults: { status: "active", generation: 1 }, lifecycles: [{ property: "status", initial: ["active"], terminal: ["closed"], transitions: [{ id: "close", from: ["active"], to: "closed" }] }] })
const CreateInput = Schema.Struct({ id: Schema.String, generation: Schema.Int })
const CloseInput = Schema.Struct({ id: Schema.String, next_generation: Schema.Int })
const IdRef = Schema.Struct({ id: Schema.String })
export const CreateWarehouse = Norn.action({ id: "dx.warehouse.create", title: "Create warehouse", version: "0.1.0", scopeRequired: ["orgId", "environmentId"], idempotent: true, ledgered: true, input: CreateInput, output: IdRef, derive: [{ field: "generation", expression: Norn.expression(Schema.Struct({ id: Schema.String }), () => 1), inputRequired: false }], writes: [{ type: Warehouse, change: "created" }], effect: { kind: "upsert_input_object", type: Warehouse, objectIdField: "id", writeMode: { kind: "create_only" } } })
export const CloseWarehouse = Norn.action({ id: "dx.warehouse.close", title: "Close warehouse", version: "0.1.0", scopeRequired: ["orgId", "environmentId"], idempotent: true, ledgered: true, input: CloseInput, output: IdRef, slice: [{ name: "warehouse", type: Warehouse, key: { property: { from: "input", property: "id" } } }], aggregates: [{ name: "all_warehouses", type: Warehouse, aggregate: { kind: "count" }, maxItems: 100 }], derive: [{ field: "next_generation", expression: Norn.expression(Schema.Struct({ input: CloseInput, slice: Schema.Struct({ warehouse: Schema.Struct({ generation: Schema.Int }) }) }), (ctx) => ctx.slice.warehouse.generation + 1, { root: "context" }), inputRequired: false }], preconditions: [Norn.expression(Schema.Struct({ input: CloseInput, slice: Schema.Struct({ warehouse: Schema.Struct({ status: Schema.String }) }), aggregates: Schema.Struct({ all_warehouses: Schema.Int }) }), (ctx) => ctx.slice.warehouse.status === "active" && ctx.aggregates.all_warehouses > 0, { root: "context" })], writes: [{ type: Warehouse, change: "modified" }], effect: { kind: "fire_transition", type: Warehouse, objectIdField: "id", lifecycle: "status", transition: "close", setFields: { generation: "next_generation" } } })"#;

const DX_SUGAR_CONCISE_SRC: &str = r#"import { Schema } from "effect"
import { Norn } from "@norn/authoring"
export const Warehouse = Norn.type({ name: "dx.Warehouse", title: "Warehouse", version: "0.1.0", properties: Schema.Struct({ id: Schema.String, status: Schema.Literals(["active", "closed"]), generation: Schema.Int }), identity: ["id"], defaults: { status: "active", generation: 1 }, lifecycles: [{ property: "status", initial: ["active"], terminal: ["closed"], transitions: [{ id: "close", from: ["active"], to: "closed" }] }] })
const CreateInput = Schema.Struct({ id: Schema.String, generation: Schema.Int })
const CloseInput = Schema.Struct({ id: Schema.String, next_generation: Schema.Int })
const IdRef = Schema.Struct({ id: Schema.String })
export const CreateWarehouse = Norn.action({ id: "dx.warehouse.create", title: "Create warehouse", version: "0.1.0", input: CreateInput, output: IdRef, derive: [{ field: "generation", expression: () => 1, inputRequired: false }], effect: { kind: "upsert_input_object", type: Warehouse, objectIdField: "id", writeMode: { kind: "create_only" } } })
export const CloseWarehouse = Norn.action({ id: "dx.warehouse.close", title: "Close warehouse", version: "0.1.0", input: CloseInput, output: IdRef, slice: [{ name: "warehouse", type: Warehouse, key: { input: "id" } }], aggregates: [{ name: "all_warehouses", type: Warehouse, aggregate: { kind: "count" }, maxItems: 100 }], derive: [{ field: "next_generation", expression: (ctx) => ctx.slice.warehouse.generation + 1, inputRequired: false }], preconditions: [(ctx) => ctx.slice.warehouse.status === "active" && ctx.aggregates.all_warehouses > 0], effect: { kind: "fire_transition", type: Warehouse, objectIdField: "id", lifecycle: "status", transition: "close", setFields: { generation: "next_generation" } } })"#;

const DX_SUGAR_AMBIENT_REJECT_SRC: &str = r#"
import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const Input = Schema.Struct({ id: Schema.String })
export const Bad = Norn.action({
  id: "dx.bad.ambient",
  title: "Bad",
  version: "0.1.0",
  input: Input,
  output: Input,
  preconditions: [(ctx) => Date.now() > 0 && ctx.input.id !== ""],
})
"#;

const DX_SUGAR_NON_BOOL_REJECT_SRC: &str = r#"
import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const Input = Schema.Struct({ id: Schema.String })
export const Bad = Norn.action({
  id: "dx.bad.non_bool",
  title: "Bad",
  version: "0.1.0",
  input: Input,
  output: Input,
  preconditions: [(ctx) => ctx.input.id],
})
"#;

#[test]
fn regression_action_dx_sugar_matches_verbose_ir_and_fails_closed()
-> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let checker = ProfileChecker::new(profile.clone());
    let (_, mut vfs) = mount_pinned_packages(&profile)?;
    let paths = [
        "/reg/dx_verbose.ts",
        "/reg/dx_concise.ts",
        "/reg/dx_ambient.ts",
        "/reg/dx_non_bool.ts",
    ];
    vfs.add_file("/reg/dx_verbose.ts", DX_SUGAR_VERBOSE_SRC)?;
    vfs.add_file("/reg/dx_concise.ts", DX_SUGAR_CONCISE_SRC)?;
    vfs.add_file("/reg/dx_ambient.ts", DX_SUGAR_AMBIENT_REJECT_SRC)?;
    vfs.add_file("/reg/dx_non_bool.ts", DX_SUGAR_NON_BOOL_REJECT_SRC)?;

    let program = AuthoringProgram::new(vfs, &paths, profile)?
        .with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);
    let out =
        compile_definitions_program(&checker, &program, &paths, |_| DefinitionsCompileOptions {
            envelope: EnvelopeOptions {
                scope: demo_scope(),
                source_path: "dx.ts".to_owned(),
                registry_package_path: None,
            },
            ..DefinitionsCompileOptions::default()
        })?;

    let Some(DefinitionsCompileOutcome::Ok(verbose)) = out.first() else {
        return Err(format!("verbose DX module failed: {:?}", out.first()).into());
    };
    let Some(DefinitionsCompileOutcome::Ok(concise)) = out.get(1) else {
        return Err(format!("concise DX module failed: {:?}", out.get(1)).into());
    };
    assert_eq!(
        canonical_json(&serde_json::Value::Array(concise.artifacts.clone()))?,
        canonical_json(&serde_json::Value::Array(verbose.artifacts.clone()))?,
        "concise action/entity DX must lower to byte-identical canonical IR"
    );

    let Some(DefinitionsCompileOutcome::Err { diagnostics: amb }) = out.get(2) else {
        return Err(
            "expected ambient Date.now() inside action precondition lambda to refuse".into(),
        );
    };
    assert!(amb.iter().any(|d| d.code == "NORN-FLOW-AMBIENT"));

    let Some(DefinitionsCompileOutcome::Err {
        diagnostics: non_bool,
    }) = out.get(3)
    else {
        return Err("expected non-Boolean action precondition lambda to refuse".into());
    };
    assert!(
        non_bool.iter().any(|d| {
            (d.code == "NORN-FLOW-TYPE" && d.message.contains("boolean"))
                || (d.code == "NORN-FLOW-EXPRESSION" && d.message.contains("Boolean"))
        }),
        "expected non-Boolean action precondition diagnostic, got {non_bool:?}"
    );
    Ok(())
}

#[test]
fn exact_round_call_lowers_to_declared_zen_site() -> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let checker = ProfileChecker::new(profile.clone());
    let (_, mut vfs) = mount_pinned_packages(&profile)?;
    let path = "/reg/round.ts";
    let source = r#"
import { Schema } from "effect"
import { Norn } from "@norn/authoring"
export const Rounded = Norn.decision({
  id: "test.round", title: "Explicit floor", version: "1.0.0",
  contract: "sub_decision", scopeRequired: ["orgId"],
  input: Schema.Struct({ value: Norn.decimal(3) }),
  output: Schema.Struct({ value: Norn.decimal(2) }),
}, input => ({ value: Norn.round(input.value, 2, "floor") }))
"#;
    vfs.add_file(path, source)?;
    let program = AuthoringProgram::new(vfs, &[path], profile.clone())?
        .with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);
    let out = compile_definitions_program(&checker, &program, &[path], |file| {
        DefinitionsCompileOptions {
            envelope: EnvelopeOptions {
                scope: demo_scope(),
                source_path: file.trim_start_matches('/').to_owned(),
                registry_package_path: None,
            },
            ..DefinitionsCompileOptions::default()
        }
    })?;
    let Some(DefinitionsCompileOutcome::Ok(compiled)) = out.first() else {
        return Err(format!("round lowering failed: {out:?}").into());
    };
    let json = canonical_json(&serde_json::Value::Array(compiled.artifacts.clone()))?;
    assert!(json.contains("floor"));
    assert!(json.contains("round("));
    for invalid in [
        "Norn.round(input.value, 19, \"floor\")",
        "Norn.round(input.value, input.value, \"floor\")",
        "Norn.round(input.value, 2, \"unknown\")",
    ] {
        let (_, mut vfs) = mount_pinned_packages(&profile)?;
        vfs.add_file(
            path,
            source.replace("Norn.round(input.value, 2, \"floor\")", invalid),
        )?;
        let rejected = compile_definitions_vfs(
            &checker,
            vfs,
            &[path],
            Some(PINNED_EFFECT_DIST_PREFIX),
            |file| DefinitionsCompileOptions {
                envelope: EnvelopeOptions {
                    scope: demo_scope(),
                    source_path: file.trim_start_matches('/').to_owned(),
                    registry_package_path: None,
                },
                ..DefinitionsCompileOptions::default()
            },
        )?;
        assert!(
            matches!(rejected.first(), Some(DefinitionsCompileOutcome::Err { diagnostics }) if !diagnostics.is_empty()),
            "{invalid}: {rejected:?}"
        );
    }
    Ok(())
}

const NULL_GUARD_ACTION_SRC: &str = r#"
import { Schema } from "effect"
import { Norn } from "@norn/authoring"

const Input = Schema.Struct({ id: Schema.String, amount: Schema.NullOr(AMOUNT_TYPE) })
const IdRef = Schema.Struct({ id: Schema.String })
export const Guarded = Norn.action({
  id: "dx.guarded.amount",
  title: "Guarded amount",
  version: "0.1.0",
  input: Input,
  output: IdRef,
  preconditions: [(ctx) => PRECONDITION],
})
"#;

fn compile_null_guard_action(
    checker: &ProfileChecker,
    profile: &Profile,
    amount: &str,
    precondition: &str,
) -> Result<Vec<DefinitionsCompileOutcome>, Box<dyn std::error::Error>> {
    let (_, mut vfs) = mount_pinned_packages(profile)?;
    let path = "/reg/null_guard.ts";
    vfs.add_file(
        path,
        NULL_GUARD_ACTION_SRC
            .replace("AMOUNT_TYPE", amount)
            .replace("PRECONDITION", precondition),
    )?;
    Ok(compile_definitions_vfs(
        checker,
        vfs,
        &[path],
        Some(PINNED_EFFECT_DIST_PREFIX),
        |file| DefinitionsCompileOptions {
            envelope: EnvelopeOptions {
                scope: demo_scope(),
                source_path: file.trim_start_matches('/').to_owned(),
                registry_package_path: None,
            },
            ..DefinitionsCompileOptions::default()
        },
    )?)
}

/// The right operand of `&&`/`||` and each `?:` branch
/// see the reads an explicit null guard proves non-null, exactly as the ZEN
/// checker narrows the rendered precondition (`norn-expr` checks the same
/// rendered text in `authoring_rendered_null_guards_admit_in_zen`).
/// Unguarded reads still refuse.
#[test]
fn action_precondition_null_guards_narrow_like_zen() -> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let checker = ProfileChecker::new(profile.clone());
    for amount in ["Schema.Int", "Norn.decimal(2)"] {
        for (precondition, rendered) in [
            (
                "ctx.input.amount !== null && ctx.input.amount > 0",
                "(input.amount != null) and (input.amount > 0)",
            ),
            (
                "ctx.input.amount === null || ctx.input.amount > 0",
                "(input.amount == null) or (input.amount > 0)",
            ),
            (
                "ctx.input.amount !== null ? ctx.input.amount > 0 : false",
                "(input.amount != null) ? (input.amount > 0) : false",
            ),
        ] {
            let out = compile_null_guard_action(&checker, &profile, amount, precondition)?;
            let Some(DefinitionsCompileOutcome::Ok(compiled)) = out.first() else {
                return Err(format!("{amount} `{precondition}` must compile: {out:?}").into());
            };
            let json = canonical_json(&serde_json::Value::Array(compiled.artifacts.clone()))?;
            assert!(
                json.contains(rendered),
                "{amount} `{precondition}` must render `{rendered}`: {json}"
            );
        }
        for precondition in [
            "ctx.input.amount > 0",
            "ctx.input.amount !== null || ctx.input.amount > 0",
            "ctx.input.amount === null && ctx.input.amount > 0",
            "ctx.input.amount !== null ? false : ctx.input.amount > 0",
            "(ctx.input.amount !== null && ctx.input.amount > 0) || ctx.input.amount > 1",
        ] {
            let out = compile_null_guard_action(&checker, &profile, amount, precondition)?;
            assert!(
                matches!(out.first(), Some(DefinitionsCompileOutcome::Err { diagnostics }) if !diagnostics.is_empty()),
                "{amount} `{precondition}` must refuse: {out:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn l1_l2_object_and_vocabulary_constructors_lower_and_preserve_retained_approval()
-> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let checker = ProfileChecker::new(profile.clone());
    let (_, mut vfs) = mount_pinned_packages(&profile)?;
    let opts = |file: &str| DefinitionsCompileOptions {
        envelope: EnvelopeOptions {
            scope: demo_scope(),
            source_path: file.trim_start_matches('/').to_owned(),
            registry_package_path: None,
        },
        ..DefinitionsCompileOptions::default()
    };
    vfs.add_file(
        "/app/defs.ts",
        r#"import { Schema } from "effect"
import { Norn } from "@norn/authoring"
const P = Schema.Struct({ id: Schema.String })
export const Tax = Norn.vocabulary({ name: "shop.tax_category", title: "Tax category", version: "0.1.0", values: ["standard", " exempt "], description: "Tax codes." })
export const Obs = Norn.observation({ name: "shop.Reading", title: "Reading", version: "0.1.0", properties: P, identity: ["id"], implements: ["core.TimeInterval", "core.Observation"] })
export const Evt = Norn.economicEvent({ name: "shop.Shipment", title: "Shipment", version: "0.1.0", properties: P, identity: ["id"] })
export const Com = Norn.commitment({ name: "shop.OrderLine", title: "Order line", version: "0.1.0", properties: P, identity: ["id"] })
export const Res = Norn.resource({ name: "shop.Item", title: "Item", version: "0.1.0", properties: Schema.Struct({ id: Schema.String, tax: Norn.ref("shop.tax_category") }), identity: ["id"] })
export const Agt = Norn.agent({ name: "shop.Party", title: "Party", version: "0.1.0", properties: P, identity: ["id"] })
export const Apr = Norn.approval({ name: "shop.SignOff", title: "Sign off", version: "0.1.0", properties: P, identity: ["id"] })
export const Act = Norn.action({ id: "shop.item.create", title: "Create", version: "0.1.0", scopeRequired: ["orgId"], idempotent: true, ledgered: true, input: P, output: P, writes: [{ type: Res, change: "created" }], effect: { kind: "upsert_input_object", type: Res, objectIdField: "id" } })
export const Gate = Norn.approval({ id: "shop.gate", action: Act, decider: { roles: ["Manager"] }, question: "Approve?", risk: "medium", on: Res })
export const Pack = Norn.pack({ id: "shop.pack", title: "Shop", version: "0.1.0", artifacts: [Tax, Obs, Evt, Com, Res, Agt, Apr] })
"#,
    )?;
    let out = compile_definitions_vfs(
        &checker,
        vfs,
        &["/app/defs.ts"],
        Some(PINNED_EFFECT_DIST_PREFIX),
        opts,
    )?;
    let Some(DefinitionsCompileOutcome::Ok(compiled)) = out.first() else {
        return Err(format!("expected ok: {out:?}").into());
    };
    let by_id = |id: &str| compiled.artifacts.iter().find(|a| a["artifactId"] == id);
    assert_eq!(
        by_id("shop.tax_category.entity").and_then(|a| a.pointer("/payload/propertyTypes/0/type")),
        Some(
            &serde_json::json!({ "kind": "enum", "values": [{ "value": "standard" }, { "value": " exempt " }] })
        )
    );
    assert_eq!(
        by_id("shop.tax_category.entity").and_then(|a| a.pointer("/payload/objectType")),
        None
    );
    for (id, iface) in [
        (
            "shop.Reading.entity",
            serde_json::json!(["core.Observation", "core.TimeInterval"]),
        ),
        (
            "shop.Shipment.entity",
            serde_json::json!(["core.EconomicEvent"]),
        ),
        (
            "shop.OrderLine.entity",
            serde_json::json!(["core.Commitment"]),
        ),
        ("shop.Item.entity", serde_json::json!(["core.Resource"])),
        ("shop.Party.entity", serde_json::json!(["core.Agent"])),
        ("shop.SignOff.entity", serde_json::json!(["gov.Approval"])),
    ] {
        assert_eq!(
            by_id(id).and_then(|a| a.pointer("/payload/objectType/implements")),
            Some(&iface),
            "{id}"
        );
    }
    assert_eq!(compiled.retained.len(), 1);
    assert_eq!(compiled.retained[0].id, "shop.gate");
    for bad in [
        r#"export const X = Norn.vocabulary({ name: "NoDot", title: "Bad", version: "0.1.0", values: ["a"] })"#,
        r#"export const X = Norn.vocabulary({ name: "shop.empty", title: "Bad", version: "0.1.0", values: [] })"#,
        r#"export const X = Norn.vocabulary({ name: "shop.dup", title: "Bad", version: "0.1.0", values: ["a", "a"] })"#,
        r#"export const X = Norn.vocabulary({ name: "shop.ws", title: "Bad", version: "0.1.0", values: ["   "] })"#,
        r#"export const X = Norn.vocabulary({ name: "shop.bom", title: "Bad", version: "0.1.0", values: ["\uFEFF"] })"#,
        r#"export const X = Norn.vocabulary({ name: "shop.nel", title: "Bad", version: "0.1.0", values: ["\u0085"] })"#,
        r#"import { Schema } from "effect"; export const Keep = Norn.vocabulary({ name: "shop.keep", title: "Keep", version: "0.1.0", values: ["a"] }); export default Norn.approval({ name: "shop.SignOff", title: "Sign off", version: "0.1.0", properties: Schema.Struct({ id: Schema.String }), identity: ["id"] })"#,
    ] {
        let (_, mut bv) = mount_pinned_packages(&profile)?;
        bv.add_file(
            "/app/bad.ts",
            format!("import {{ Norn }} from \"@norn/authoring\"\n{bad}\n"),
        )?;
        let res = compile_definitions_vfs(
            &checker,
            bv,
            &["/app/bad.ts"],
            Some(PINNED_EFFECT_DIST_PREFIX),
            opts,
        )?;
        assert!(
            matches!(res.first(), Some(DefinitionsCompileOutcome::Err { .. })),
            "{bad} must fail: {res:?}"
        );
    }
    Ok(())
}
