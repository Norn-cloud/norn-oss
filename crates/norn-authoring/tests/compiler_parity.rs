//! Golden parity and standalone native compiler integration tests for `norn-authoring`.

use std::collections::BTreeMap;
use std::path::Path;

use super::support::{mount_pinned_packages, mount_ts_dir};

use norn_authoring::{
    AuthoringProgram, BoundedVfs, CompilerLimits, DashboardsCompileOutcome,
    DefinitionsCompileOptions, DefinitionsCompileOutcome, EnvelopeOptions, FlowCompileOptions,
    FlowCompileOutcome, LimitsEnvelope, LimitsProfile, PENDING_SOURCE_SHA256,
    PINNED_EFFECT_DIST_PREFIX, Profile, ProfileChecker, QuestionsCompileOutcome,
    ValueSchemasCompileOutcome, canonical_json, compact_canonical_json, compile_dashboards_program,
    compile_definitions_program, compile_definitions_vfs, compile_flow_program,
    compile_questions_program, compile_value_schemas_program, flow_limits, norn1_sha256,
    render_flow_limits,
};
use serde_json::{Map, Value};

fn demo_scope() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("environmentId".to_owned(), "dev".to_owned()),
        ("orgId".to_owned(), "org_demo".to_owned()),
    ])
}

fn expected_code_header(path: &Path) -> Result<String, Box<dyn std::error::Error>> {
    let text = std::fs::read_to_string(path)?;
    for line in text.lines() {
        if let Some(code) = line.trim().strip_prefix("// expect: ") {
            return Ok(code.trim().to_owned());
        }
    }
    Err(format!("{} has no `// expect: CODE` header", path.display()).into())
}

const STANDALONE_DEFS_TS: &str = r#"import { Norn } from "@norn/authoring"
export const Source = Norn.sourceSchema({ id: "demo.erp.source", title: "ERP Source", version: "1.0.0", source: { system: "erp", instance: "prod" }, observedAt: "2026-01-01T00:00:00Z", adapter: { name: "erp_sync", version: "1.0.0" }, rawMetadata: { uri: "s3://demo/erp/schema.json", sha256: "0000000000000000000000000000000000000000000000000000000000000000" }, datasets: [{ id: "orders", nativeName: "orders", kind: "table" }], fields: [{ dataset: "orders", name: "id", ordinal: 1, nativeType: "varchar", typeCandidate: { type: "string", origin: "declared" } }] })
export const Setting = Norn.setting({ id: "demo.setting.tax_rate", title: "Tax Rate", version: "1.0.0", settingKey: "tax.rate", valueType: "number", value: "0.12", effectiveFrom: "2026-01-01T00:00:00Z", review: { state: "active" }, scopeRequired: ["orgId"] })
export const ErpMapping = Norn.mapping({ id: "demo.erp.orders", title: "ERP Orders", version: "1.0.0", source: Source, interfaces: [], maps: [] })
"#;

const STANDALONE_INEXACT_TS: &str = r#"import { Norn } from "@norn/authoring"
export const BadSetting = Norn.setting({ id: "demo.setting.bad_rate", title: "Bad Rate", version: "1.0.0", settingKey: "tax.bad", valueType: "number", value: "1e-5", effectiveFrom: "2026-01-01T00:00:00Z", review: { state: "active" }, scopeRequired: ["orgId"] })
"#;

#[test]
fn standalone_definitions_and_source_schema_binding_without_effect_package()
-> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let checker = ProfileChecker::new(profile);

    let mut vfs = BoundedVfs::default();
    vfs.add_file("/app/defs.ts", STANDALONE_DEFS_TS)?;
    vfs.add_file("/app/inexact.ts", STANDALONE_INEXACT_TS)?;

    let outcomes = compile_definitions_vfs(
        &checker,
        vfs,
        &["/app/defs.ts", "/app/inexact.ts"],
        None,
        |file| DefinitionsCompileOptions {
            envelope: EnvelopeOptions {
                scope: demo_scope(),
                source_path: file.trim_start_matches('/').to_owned(),
                registry_package_path: None,
            },
            ..DefinitionsCompileOptions::default()
        },
    )?;
    assert_eq!(outcomes.len(), 2);

    let Some(DefinitionsCompileOutcome::Ok(ok_out)) = outcomes.first() else {
        return Err(format!("expected defs.ts to compile, got: {:?}", outcomes.first()).into());
    };
    assert_eq!(ok_out.artifacts.len(), 3);
    assert!(ok_out.warnings.is_empty(), "{:?}", ok_out.warnings);
    let by_kind: BTreeMap<_, _> = ok_out
        .artifacts
        .iter()
        .map(|a| (a["kind"].as_str().unwrap(), a))
        .collect();
    let source_sha = norn1_sha256(by_kind["source_schema"]).ok_or("source hash")?;
    assert_ne!(source_sha, PENDING_SOURCE_SHA256);
    assert_eq!(
        by_kind["mapping"]["payload"]["source"]["sha256"],
        source_sha
    );
    let setting = by_kind["setting"];
    assert_eq!(setting["payload"]["value"], "0.12");
    assert_ne!(
        norn1_sha256(setting).ok_or("setting hash")?,
        PENDING_SOURCE_SHA256
    );
    let Some(DefinitionsCompileOutcome::Err { diagnostics }) = outcomes.get(1) else {
        return Err("expected binary JS number in Norn.setting to be refused".into());
    };
    assert!(
        diagnostics.iter().any(|d| d.code == "NORN-FLOW-LITERAL"),
        "expected NORN-FLOW-LITERAL for VAL-EXACT-1 refusal, got: {diagnostics:?}"
    );
    Ok(())
}

#[test]
fn golden_flow_parity_matches_ts_compiler_and_limits() -> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let checker = ProfileChecker::new(profile.clone());
    let (root, mut vfs) = mount_pinned_packages(&profile)?;

    let flows_dir = root.join("fixtures/flows");
    mount_ts_dir(
        &mut vfs,
        &flows_dir.join("support"),
        "/tools/norn-ts/fixtures/flows/support",
    )?;
    let flow_names = [
        "sequence",
        "route",
        "typed-failure",
        "retry-timer",
        "terminal-fact",
    ];
    let mut flow_roots = Vec::with_capacity(flow_names.len().saturating_add(1));
    for name in flow_names {
        let disk = flows_dir.join(format!("{name}.source.ts"));
        let vpath = format!("/tools/norn-ts/fixtures/flows/{name}.source.ts");
        vfs.add_file(&vpath, std::fs::read_to_string(&disk)?)?;
        flow_roots.push(vpath);
    }
    let vert_dir = root.join("fixtures/vertical");
    mount_ts_dir(
        &mut vfs,
        &vert_dir.join("support"),
        "/tools/norn-ts/fixtures/vertical/support",
    )?;
    let vert_vpath = "/tools/norn-ts/fixtures/vertical/route-message.source.ts";
    vfs.add_file(
        vert_vpath,
        std::fs::read_to_string(vert_dir.join("route-message.source.ts"))?,
    )?;
    flow_roots.push(vert_vpath.to_owned());

    let root_slices: Vec<&str> = flow_roots.iter().map(String::as_str).collect();
    let program = AuthoringProgram::new(vfs, &root_slices, profile)?
        .with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);

    let limits_profile = LimitsProfile {
        id: "norn.limits".to_owned(),
        version: 1,
        envelope: LimitsEnvelope {
            max_commands: 16,
            max_events: 16,
            max_output_bytes: 65_536,
            max_timers: 16,
        },
    };

    for name in flow_names {
        verify_one_flow_golden(&checker, &program, &flows_dir, name, &limits_profile)?;
    }
    verify_vertical_flow_golden(&checker, &program, &vert_dir, vert_vpath)?;
    Ok(())
}

fn verify_one_flow_golden(
    checker: &ProfileChecker,
    program: &AuthoringProgram,
    flows_dir: &Path,
    name: &str,
    limits_profile: &LimitsProfile,
) -> Result<(), Box<dyn std::error::Error>> {
    let vpath = format!("/tools/norn-ts/fixtures/flows/{name}.source.ts");
    let opts = FlowCompileOptions {
        envelope: EnvelopeOptions {
            scope: demo_scope(),
            source_path: format!("tools/norn-ts/fixtures/flows/{name}.flow.ts"),
            registry_package_path: None,
        },
        include_flow_source_map: true,
        source_root: "/".to_owned(),
        tool_root: "/tools/norn-ts".to_owned(),
        unsafe_zen: norn_authoring::UnsafeZenPolicy::Warn,
        limits: CompilerLimits::default(),
    };
    let outcomes = compile_flow_program(checker, program, &[vpath.as_str()], &opts)?;
    let Some(FlowCompileOutcome::Ok(out)) = outcomes.into_iter().next() else {
        return Err(format!("flow fixture `{name}` failed to compile").into());
    };
    let actual_json = canonical_json(&Value::Array(out.artifacts.clone()))?;
    let golden_json = std::fs::read_to_string(flows_dir.join(format!("{name}.ir.json")))?;
    assert_eq!(
        actual_json, golden_json,
        "flow golden mismatch for `{name}`"
    );

    let repeat = compile_flow_program(checker, program, &[vpath.as_str()], &opts)?;
    let Some(FlowCompileOutcome::Ok(repeat_out)) = repeat.into_iter().next() else {
        return Err(format!("repeat compile of `{name}` failed").into());
    };
    assert_eq!(
        canonical_json(&Value::Array(repeat_out.artifacts))?,
        actual_json,
        "non-deterministic flow compilation for `{name}`"
    );

    let limits = flow_limits(&out.definition, &out.artifacts, limits_profile);
    assert!(
        limits.checks.iter().all(|c| c.ok),
        "flow `{name}` exceeded limits: {:?}",
        limits.checks
    );
    let rendered = render_flow_limits(&[limits]);
    assert!(rendered.contains(&out.definition.meta.id));
    Ok(())
}

fn verify_vertical_flow_golden(
    checker: &ProfileChecker,
    program: &AuthoringProgram,
    vert_dir: &Path,
    vert_vpath: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let vert_opts = FlowCompileOptions {
        envelope: EnvelopeOptions {
            scope: BTreeMap::from([
                ("environmentId".to_owned(), "main".to_owned()),
                ("orgId".to_owned(), "tenant_acme".to_owned()),
            ]),
            source_path: "tools/norn-ts/fixtures/vertical/route-message.source.ts".to_owned(),
            registry_package_path: None,
        },
        include_flow_source_map: false,
        source_root: "/".to_owned(),
        tool_root: "/tools/norn-ts".to_owned(),
        unsafe_zen: norn_authoring::UnsafeZenPolicy::Warn,
        limits: CompilerLimits::default(),
    };
    let vert_outcomes = compile_flow_program(checker, program, &[vert_vpath], &vert_opts)?;
    let Some(FlowCompileOutcome::Ok(vert_out)) = vert_outcomes.into_iter().next() else {
        return Err("vertical flow fixture `route-message` failed to compile".into());
    };
    let vert_actual = canonical_json(&Value::Array(vert_out.artifacts))?;
    let vert_golden = std::fs::read_to_string(vert_dir.join("route-message.ir.json"))?;
    assert_eq!(vert_actual, vert_golden, "vertical flow golden mismatch");
    Ok(())
}

#[test]
fn golden_definitions_and_schema_parity_matches_ts_compiler()
-> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let checker = ProfileChecker::new(profile.clone());
    let (root, mut vfs) = mount_pinned_packages(&profile)?;

    let defs_dir = root.join("fixtures/definitions");
    let schema_dir = root.join("fixtures/schema");
    let def_cases = [
        (&defs_dir, "fixtures/definitions", "crm", false),
        (&defs_dir, "fixtures/definitions", "jewelry-pricing", true),
        (&defs_dir, "fixtures/definitions", "pack", false),
        (&schema_dir, "fixtures/schema", "invoice", false),
        (&schema_dir, "fixtures/schema", "precision", false),
    ];
    let closed_vpath = "/tools/norn-ts/fixtures/schema/closed.source.ts";
    vfs.add_file(
        closed_vpath,
        std::fs::read_to_string(schema_dir.join("closed.source.ts"))?,
    )?;

    let mut case_meta = Vec::with_capacity(def_cases.len());
    for (dir, rel, stem, compact_golden) in def_cases {
        let vpath = format!("/tools/norn-ts/{rel}/{stem}.source.ts");
        let source_path = format!("tools/norn-ts/{rel}/{stem}.source.ts");
        vfs.add_file(
            &vpath,
            std::fs::read_to_string(dir.join(format!("{stem}.source.ts")))?,
        )?;
        case_meta.push((
            dir.join(format!("{stem}.ir.json")),
            vpath,
            source_path,
            compact_golden,
        ));
    }
    let mut root_files: Vec<&str> = vec![closed_vpath];
    for (_, vpath, _, _) in &case_meta {
        root_files.push(vpath.as_str());
    }

    let program = AuthoringProgram::new(vfs, &root_files, profile)?
        .with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);

    for (golden_path, vpath, source_path, compact_golden) in &case_meta {
        let outcomes = compile_definitions_program(&checker, &program, &[vpath.as_str()], |_| {
            DefinitionsCompileOptions {
                envelope: EnvelopeOptions {
                    scope: demo_scope(),
                    source_path: source_path.clone(),
                    registry_package_path: None,
                },
                tool_root: "/tools/norn-ts".to_owned(),
                ..DefinitionsCompileOptions::default()
            }
        })?;
        let Some(DefinitionsCompileOutcome::Ok(out)) = outcomes.into_iter().next() else {
            return Err(format!("definition fixture `{source_path}` failed to compile").into());
        };
        let actual = if *compact_golden {
            format!(
                "{}\n",
                compact_canonical_json(&Value::Array(out.artifacts))?
            )
        } else {
            canonical_json(&Value::Array(out.artifacts))?
        };
        let expected = std::fs::read_to_string(golden_path)?;
        assert_eq!(actual, expected, "golden mismatch for `{source_path}`");
    }

    let closed_outcome =
        compile_value_schemas_program(&checker, &program, closed_vpath, CompilerLimits::default())?;
    let ValueSchemasCompileOutcome::Ok { schemas } = closed_outcome else {
        return Err("closed.source.ts failed to compile value schemas".into());
    };
    let mut schema_map = Map::new();
    for (name, compiled_schema) in schemas {
        schema_map.insert(name, compiled_schema.to_json());
    }
    let actual_closed = canonical_json(&Value::Object(schema_map))?;
    let expected_closed = std::fs::read_to_string(schema_dir.join("closed.schemas.json"))?;
    assert_eq!(
        actual_closed, expected_closed,
        "closed.schemas.json mismatch"
    );
    Ok(())
}

#[test]
fn golden_questions_and_dashboards_parity_matches_ts_compiler()
-> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let checker = ProfileChecker::new(profile.clone());
    let (root, mut vfs) = mount_pinned_packages(&profile)?;

    let question_vpath = "/tools/norn-ts/fixtures/questions/scrap-yield.ts";
    let dashboard_vpath = "/tools/norn-ts/fixtures/dashboards/refinery.ts";
    vfs.add_file(
        question_vpath,
        std::fs::read_to_string(root.join("fixtures/questions/scrap-yield.ts"))?,
    )?;
    vfs.add_file(
        dashboard_vpath,
        std::fs::read_to_string(root.join("fixtures/dashboards/refinery.ts"))?,
    )?;

    let program = AuthoringProgram::new(vfs, &[question_vpath, dashboard_vpath], profile)?
        .with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);

    let question_outcome = compile_questions_program(
        &checker,
        &program,
        question_vpath,
        CompilerLimits::default(),
        false,
    )?;
    let QuestionsCompileOutcome::Ok { questions } = question_outcome else {
        return Err("scrap-yield.ts failed to compile questions".into());
    };
    let question_expected =
        std::fs::read_to_string(root.join("fixtures/questions/scrap-yield.question.json"))?;
    assert_eq!(
        format!("{}\n", compact_canonical_json(&Value::Array(questions))?),
        question_expected,
        "scrap-yield.question.json mismatch"
    );

    let dashboard_outcome = compile_dashboards_program(
        &checker,
        &program,
        dashboard_vpath,
        CompilerLimits::default(),
    )?;
    let DashboardsCompileOutcome::Ok { dashboards } = dashboard_outcome else {
        return Err("refinery.ts failed to compile dashboards".into());
    };
    let dashboard_expected: Value = serde_json::from_str(&std::fs::read_to_string(
        root.join("fixtures/dashboards/refinery.dashboard.json"),
    )?)?;
    assert_eq!(
        Value::Array(dashboards),
        dashboard_expected,
        "refinery.dashboard.json mismatch"
    );
    Ok(())
}

#[test]
fn compiler_rejection_parity_preserves_profile_and_schema_refusals()
-> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let checker = ProfileChecker::new(profile.clone());
    let (ts_root, mut vfs) = mount_pinned_packages(&profile)?;

    let corpus_dir = ts_root.join("corpus");
    mount_ts_dir(&mut vfs, &corpus_dir.join("support"), "/corpus/support")?;
    let reject_names = mount_ts_dir(&mut vfs, &corpus_dir.join("reject"), "/corpus/reject")?;
    let invalid_dir = ts_root.join("fixtures/schema/invalid");
    let invalid_names = mount_ts_dir(&mut vfs, &invalid_dir, "/schema/invalid")?;
    let invalid_closed_dir = ts_root.join("fixtures/schema/invalid-closed");
    let invalid_closed_names =
        mount_ts_dir(&mut vfs, &invalid_closed_dir, "/schema/invalid-closed")?;

    let reject_paths: Vec<_> = reject_names
        .iter()
        .map(|name| format!("/corpus/reject/{name}"))
        .collect();
    let flow_reject_slices: Vec<_> = reject_paths.iter().map(String::as_str).collect();
    let schema_paths: Vec<_> = [
        ("/schema/invalid", &invalid_names),
        ("/schema/invalid-closed", &invalid_closed_names),
    ]
    .into_iter()
    .flat_map(|(prefix, names)| names.iter().map(move |name| format!("{prefix}/{name}")))
    .collect();
    let roots: Vec<_> = flow_reject_slices
        .iter()
        .copied()
        .chain(schema_paths.iter().map(String::as_str))
        .collect();
    let program = AuthoringProgram::new(vfs, &roots, profile)?
        .with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);

    let flow_outcomes = compile_flow_program(
        &checker,
        &program,
        &flow_reject_slices,
        &FlowCompileOptions::default(),
    )?;
    for (name, flow_outcome) in reject_names.iter().zip(flow_outcomes) {
        let FlowCompileOutcome::Err { diagnostics } = flow_outcome else {
            return Err(format!("reject corpus fixture `{name}` unexpectedly compiled").into());
        };
        assert!(
            !diagnostics.is_empty(),
            "reject corpus fixture `{name}` emitted no diagnostics"
        );
    }

    for name in &invalid_names {
        verify_invalid_schema_refusal(&checker, &program, &invalid_dir, name)?;
    }

    for name in &invalid_closed_names {
        let vpath = format!("/schema/invalid-closed/{name}");
        let expected_code = expected_code_header(&invalid_closed_dir.join(name))?;
        let schema_outcome = compile_value_schemas_program(
            &checker,
            &program,
            vpath.as_str(),
            CompilerLimits::default(),
        )?;
        let ValueSchemasCompileOutcome::Err { diagnostics } = schema_outcome else {
            return Err(
                format!("invalid-closed schema fixture `{name}` unexpectedly compiled").into(),
            );
        };
        assert!(
            diagnostics.iter().any(|d| d.code == expected_code),
            "invalid-closed schema `{name}` expected `{expected_code}`, got: {diagnostics:?}"
        );
    }
    Ok(())
}

fn verify_invalid_schema_refusal(
    checker: &ProfileChecker,
    program: &AuthoringProgram,
    invalid_dir: &Path,
    name: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let vpath = format!("/schema/invalid/{name}");
    let expected_code = expected_code_header(&invalid_dir.join(name))?;
    let def_outcomes = compile_definitions_program(checker, program, &[vpath.as_str()], |_| {
        DefinitionsCompileOptions {
            envelope: EnvelopeOptions {
                scope: demo_scope(),
                source_path: format!("tools/norn-ts/fixtures/schema/invalid/{name}"),
                registry_package_path: None,
            },
            ..DefinitionsCompileOptions::default()
        }
    })?;
    let Some(DefinitionsCompileOutcome::Err { diagnostics }) = def_outcomes.into_iter().next()
    else {
        return Err(format!("invalid schema fixture `{name}` unexpectedly compiled").into());
    };
    assert!(
        diagnostics.iter().any(|d| d.code == expected_code),
        "invalid schema `{name}` expected `{expected_code}`, got: {diagnostics:?}"
    );
    assert!(diagnostics.iter().all(|d| d.start.line > 0));
    Ok(())
}

#[test]
fn batch_compile_accounts_node_budget_per_module_not_across_unrelated_modules()
-> Result<(), Box<dyn std::error::Error>> {
    use std::fmt::Write as _;
    let profile = Profile::load()?;
    let checker = ProfileChecker::new(profile.clone());
    let (_, mut vfs) = mount_pinned_packages(&profile)?;
    let mut paths = Vec::with_capacity(100);
    for idx in 0_usize..100 {
        let path = format!("/batch/mod_{idx}.ts");
        let src = format!(
            "import {{ Schema }} from \"effect\"\nimport {{ Norn }} from \"@norn/authoring\"\nexport const E{idx} = Norn.type({{ name: \"batch.E{idx}\", title: \"E{idx}\", version: \"0.1.0\", properties: Schema.Struct({{ id: Schema.String }}), identity: [\"id\"] }})\n"
        );
        vfs.add_file(&path, src)?;
        paths.push(path);
    }
    let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
    let program = AuthoringProgram::new(vfs, &refs, profile.clone())?
        .with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);
    let tight = CompilerLimits {
        max_nodes: 250,
        max_modules: 4,
        ..CompilerLimits::default()
    };
    let opts = |file: &str| DefinitionsCompileOptions {
        envelope: EnvelopeOptions {
            scope: demo_scope(),
            source_path: file.trim_start_matches('/').to_owned(),
            registry_package_path: None,
        },
        limits: tight,
        ..DefinitionsCompileOptions::default()
    };
    let outcomes = compile_definitions_program(&checker, &program, &refs, opts)?;
    assert_eq!(outcomes.len(), 100);
    assert!(
        outcomes
            .iter()
            .all(|o| matches!(o, DefinitionsCompileOutcome::Ok(_))),
        "{outcomes:?}"
    );
    let (_, mut big_vfs) = mount_pinned_packages(&profile)?;
    let mut big_src = String::from(
        "import { Schema } from \"effect\"\nimport { Norn } from \"@norn/authoring\"\nexport const Big = Norn.type({ name: \"batch.Big\", title: \"Big\", version: \"0.1.0\", properties: Schema.Struct({ id: Schema.String",
    );
    for idx in 0_usize..80 {
        write!(big_src, ", f{idx}: Schema.String")?;
    }
    big_src.push_str(" }), identity: [\"id\"] })\n");
    big_vfs.add_file("/batch/big.ts", big_src)?;
    let big_res = compile_definitions_vfs(
        &checker,
        big_vfs,
        &["/batch/big.ts"],
        Some(PINNED_EFFECT_DIST_PREFIX),
        opts,
    )?;
    let Some(DefinitionsCompileOutcome::Err { diagnostics }) = big_res.first() else {
        return Err("oversized single module must still refuse with NORN-FLOW-UNBOUNDED".into());
    };
    assert!(
        diagnostics.iter().any(|d| d.code == "NORN-FLOW-UNBOUNDED"),
        "{diagnostics:?}"
    );
    Ok(())
}

#[test]
fn object_definitions_match_explicit_artifacts() -> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let (root, mut vfs) = mount_pinned_packages(&profile)?;
    let dir = root.join("fixtures/object");
    let concise = std::fs::read_to_string(dir.join("concise.ts"))?;
    let explicit = std::fs::read_to_string(dir.join("explicit.ts"))?;
    let cases = object_parity_cases(&concise, explicit);
    vfs.add_file("/concise.ts", concise)?;
    let load = |f| std::fs::read_to_string(dir.join(f));
    let (workflow, example, governed) = (
        vfs.add_file("/workflow.ts", load("workflow.ts")?)?,
        vfs.add_file("/example.ts", load("example.ts")?)?,
        vfs.add_file("/governed.ts", load("governed.ts")?)?,
    );
    let imports = vfs.add_file("/imports.ts", "import { Money } from \"@norn/units\"\nimport { defineTrait } from \"@norn/traits\"\nexport const Amount = Money")?;
    let checker = ProfileChecker::new(profile.clone());
    let mut paths = Vec::new();
    for (i, s) in cases.into_iter().enumerate() {
        paths.push(vfs.add_file(&format!("/case{i}.ts"), s)?);
    }
    let refs: Vec<_> = paths.iter().map(String::as_str).collect();
    let mut roots = refs.clone();
    roots.extend([&*workflow, &*example, &*governed, &*imports]);
    let program = AuthoringProgram::new(vfs, &roots, profile)?
        .with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);
    let flow_opts = FlowCompileOptions::default();
    let flow = compile_flow_program(&checker, &program, &[&workflow], &flow_opts)?;
    let [FlowCompileOutcome::Ok(output)] = flow.as_slice() else {
        return Err(format!("{flow:?}").into());
    };
    assert!(canonical_json(&Value::Array(output.artifacts.clone()))?.contains("demo.item.approve"));
    let def_opts = |_: &str| DefinitionsCompileOptions::default();
    let probes = [&*example, &*governed, &*imports];
    let probe = compile_definitions_program(&checker, &program, &probes, def_opts)?;
    let [
        DefinitionsCompileOutcome::Ok(example),
        DefinitionsCompileOutcome::Ok(gov),
        DefinitionsCompileOutcome::Ok(imports),
    ] = probe.as_slice()
    else {
        return Err(format!("{probe:?}").into());
    };
    let gov_json = compact_canonical_json(&Value::Array(gov.artifacts.clone()))?;
    let needles = concat!(
        r#""default":"0"|"extends":"demo.Parent"|"implements":["demo.Anchor"]|"#,
        r#""consumption":"affine"|"independentOf":["created_by"]|"#,
        r#""expression":"actor.subjectId","field":"created_by","inputRequired":false|"#,
        r#""setFields":{"reviewer":"reviewer"}|"artifactId":"demo.Sub.entity"|"#,
        r#""artifactId":"demo.sub.open.action"|"#,
        r#""access":{"artifactId":"demo.gov.policy","version":"1.0.0"}"#,
    );
    for needle in needles.split('|') {
        assert!(gov_json.contains(needle), "missing {needle}");
    }
    assert_eq!(example.examples[0].given["id"], "demo.item.approve");
    assert_eq!(imports.artifacts.len(), 0);
    let outcomes = compile_definitions_program(&checker, &program, &refs, |_| {
        DefinitionsCompileOptions::default()
    })?;
    let mut expected = None;
    for (i, outcome) in outcomes.into_iter().enumerate() {
        if i >= 3 {
            assert!(
                matches!(outcome, DefinitionsCompileOutcome::Err { .. }),
                "case {i}"
            );
            continue;
        }
        let DefinitionsCompileOutcome::Ok(output) = outcome else {
            return Err(format!("case {i}: {outcome:?}").into());
        };
        let payload = |id: &str| {
            output
                .artifacts
                .iter()
                .find(|a| a["artifactId"] == id)
                .map(|a| &a["payload"])
                .unwrap()
        };
        let pins = &payload("demo.bundle")["artifacts"];
        let labels = &payload("demo.labels")["entries"];
        assert_eq!(labels[0]["target"]["lawId"], "demo.Item.named");
        assert_eq!(labels[1]["target"]["ruleId"], "demo.rule");
        assert_eq!(pins.as_array().unwrap().len(), 8);
        assert!(
            pins.as_array()
                .unwrap()
                .iter()
                .any(|p| p["artifactId"] == "demo.Item.entity.labels" && p["version"] == "2.1.0")
        );
        let bytes = canonical_json(&Value::Array(output.artifacts))?;
        assert_eq!(expected.get_or_insert_with(|| bytes.clone()), &bytes);
    }
    Ok(())
}

fn object_parity_cases(concise: &str, explicit: String) -> Vec<String> {
    let mut cases = vec![
        explicit,
        concise.to_owned(),
        concise.replace(
            "marked(B).additive().default(0).marked(A).optional().marked(B)",
            "optional().marked(A).default(0).additive().marked(B)",
        ),
    ];
    for (from, to) in [
        (".additive()", ".additive().semiAdditive()"),
        (".optional()", ".optional().optional()"),
        (".marked(A)", ".marked(Norn.marking('demo.a'))"),
        (".default(0)", ".default(0.123)"),
        (
            r#".ratio("balance", "balance")"#,
            r#".ratio("absent", "balance")"#,
        ),
        (".default(0)", ".default(0).default(1)"),
        (".marked(A)", ".marked('demo.a')"),
        (
            "Money.marked(B).additive()",
            "({ additive: () => Money }).additive()",
        ),
        ("currency: Norn.string()", "currency: Norn.integer()"),
        (r#"["id"]"#, "['absent']"),
        (
            "id: Norn.string(), currency",
            "id: Norn.integer(), currency",
        ),
        ("laws: { named: Named.laws.named }", "laws: {}"),
        ("[Org, Item]", "[Item, Item.actions.approve]"),
    ] {
        cases.push(concise.replace(from, to));
    }
    cases
}
