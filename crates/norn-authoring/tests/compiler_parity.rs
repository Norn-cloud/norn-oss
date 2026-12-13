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
        ("environmentId".into(), "dev".into()),
        ("orgId".into(), "org_demo".into()),
    ])
}

fn def_opts(source_path: String) -> DefinitionsCompileOptions {
    DefinitionsCompileOptions {
        envelope: EnvelopeOptions {
            scope: demo_scope(),
            source_path,
            registry_package_path: None,
        },
        ..DefinitionsCompileOptions::default()
    }
}

fn expected_code_header(path: &Path) -> Result<String, Box<dyn std::error::Error>> {
    std::fs::read_to_string(path)?
        .lines()
        .find_map(|l| {
            l.trim()
                .strip_prefix("// expect: ")
                .map(|c| c.trim().to_owned())
        })
        .ok_or_else(|| format!("{} has no `// expect: CODE` header", path.display()).into())
}

const STANDALONE_DEFS_TS: &str = include_str!("fixtures/standalone-defs.ts");
const STANDALONE_INEXACT_TS: &str = include_str!("fixtures/standalone-inexact.ts");

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(3))]
    #[test]
    fn standalone_definitions_and_source_schema_binding_without_effect_package(generated in "/app/defs[a-z]{4}[.]ts") {
        let check = || -> Result<(), Box<dyn std::error::Error>> {
            let checker = ProfileChecker::new(Profile::load()?);
            let mut vfs = BoundedVfs::default();
            vfs.add_file(generated.as_str(), STANDALONE_DEFS_TS)?;
            vfs.add_file("/app/inexact.ts", STANDALONE_INEXACT_TS)?;
            let outcomes = compile_definitions_vfs(&checker, vfs, &[generated.as_str(), "/app/inexact.ts"], None, |f| {
                def_opts(f.trim_start_matches('/').to_owned())
            })?;
            let [DefinitionsCompileOutcome::Ok(ok_out), DefinitionsCompileOutcome::Err { diagnostics }] =
                outcomes.as_slice()
            else {
                return Err(format!("unexpected outcomes: {outcomes:?}").into());
            };
            assert_eq!(ok_out.artifacts.len(), 3);
            assert!(ok_out.warnings.is_empty(), "{:?}", ok_out.warnings);
            let by_kind: BTreeMap<_, _> = ok_out.artifacts.iter().map(|a| (a["kind"].as_str().unwrap(), a)).collect();
            let source_sha = norn1_sha256(by_kind["source_schema"]).ok_or("source hash")?;
            assert_ne!(source_sha, PENDING_SOURCE_SHA256);
            assert_eq!(by_kind["mapping"]["payload"]["source"]["sha256"], source_sha);
            assert_eq!(by_kind["setting"]["payload"]["value"], "0.12");
            assert_ne!(norn1_sha256(by_kind["setting"]).ok_or("setting hash")?, PENDING_SOURCE_SHA256);
            assert!(diagnostics.iter().any(|d| d.code == "NORN-FLOW-LITERAL"), "{diagnostics:?}");
            Ok(())
        };
        check().expect("boundary law");
    }
}

#[test]
fn oracle_golden_flow_parity_matches_ts_compiler_and_limits()
-> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let checker = ProfileChecker::new(profile.clone());
    let (root, mut vfs) = mount_pinned_packages(&profile)?;
    let (flows_dir, vert_dir) = (root.join("fixtures/flows"), root.join("fixtures/vertical"));
    mount_ts_dir(
        &mut vfs,
        &flows_dir.join("support"),
        "/tools/norn-ts/fixtures/flows/support",
    )?;
    mount_ts_dir(
        &mut vfs,
        &vert_dir.join("support"),
        "/tools/norn-ts/fixtures/vertical/support",
    )?;
    let flow_names = [
        "sequence",
        "route",
        "typed-failure",
        "retry-timer",
        "terminal-fact",
    ];
    let mut flow_roots: Vec<String> = flow_names
        .iter()
        .map(|name| -> Result<_, Box<dyn std::error::Error>> {
            let vpath = format!("/tools/norn-ts/fixtures/flows/{name}.source.ts");
            vfs.add_file(
                &vpath,
                std::fs::read_to_string(flows_dir.join(format!("{name}.source.ts")))?,
            )?;
            Ok(vpath)
        })
        .collect::<Result<_, _>>()?;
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
        id: "norn.limits".into(),
        version: 1,
        envelope: LimitsEnvelope {
            max_commands: 16,
            max_events: 16,
            max_output_bytes: 65_536,
            max_timers: 16,
        },
    };
    for name in flow_names {
        let vpath = format!("/tools/norn-ts/fixtures/flows/{name}.source.ts");
        let opts = FlowCompileOptions {
            envelope: EnvelopeOptions {
                scope: demo_scope(),
                source_path: format!("tools/norn-ts/fixtures/flows/{name}.flow.ts"),
                registry_package_path: None,
            },
            include_flow_source_map: true,
            tool_root: "/tools/norn-ts".into(),
            ..FlowCompileOptions::default()
        };
        let Some(FlowCompileOutcome::Ok(out)) =
            compile_flow_program(&checker, &program, &[vpath.as_str()], &opts)?
                .into_iter()
                .next()
        else {
            return Err(format!("flow fixture `{name}` failed").into());
        };
        let actual_json = canonical_json(&Value::Array(out.artifacts.clone()))?;
        assert_eq!(
            actual_json,
            std::fs::read_to_string(flows_dir.join(format!("{name}.ir.json")))?,
            "{name}"
        );
        let Some(FlowCompileOutcome::Ok(repeat)) =
            compile_flow_program(&checker, &program, &[vpath.as_str()], &opts)?
                .into_iter()
                .next()
        else {
            return Err(format!("repeat compile `{name}` failed").into());
        };
        assert_eq!(
            canonical_json(&Value::Array(repeat.artifacts))?,
            actual_json,
            "{name}"
        );
        let limits = flow_limits(&out.definition, &out.artifacts, &limits_profile);
        assert!(
            limits.checks.iter().all(|c| c.ok),
            "{name}: {:?}",
            limits.checks
        );
        assert!(render_flow_limits(&[limits]).contains(&out.definition.meta.id));
    }
    let vert_opts = FlowCompileOptions {
        envelope: EnvelopeOptions {
            scope: BTreeMap::from([
                ("environmentId".into(), "main".into()),
                ("orgId".into(), "tenant_acme".into()),
            ]),
            source_path: "tools/norn-ts/fixtures/vertical/route-message.source.ts".into(),
            registry_package_path: None,
        },
        tool_root: "/tools/norn-ts".into(),
        ..FlowCompileOptions::default()
    };
    let Some(FlowCompileOutcome::Ok(vert_out)) =
        compile_flow_program(&checker, &program, &[vert_vpath], &vert_opts)?
            .into_iter()
            .next()
    else {
        return Err("vertical flow fixture `route-message` failed".into());
    };
    assert_eq!(
        canonical_json(&Value::Array(vert_out.artifacts))?,
        std::fs::read_to_string(vert_dir.join("route-message.ir.json"))?
    );
    Ok(())
}

#[test]
fn oracle_golden_definitions_and_schema_parity_matches_ts_compiler()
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
    root_files.extend(case_meta.iter().map(|(_, vpath, _, _)| vpath.as_str()));

    let program = AuthoringProgram::new(vfs, &root_files, profile)?
        .with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);

    for (golden_path, vpath, source_path, compact_golden) in &case_meta {
        let mut opts = def_opts(source_path.clone());
        opts.tool_root = "/tools/norn-ts".into();
        let outcomes =
            compile_definitions_program(&checker, &program, &[vpath.as_str()], |_| opts.clone())?;
        let [DefinitionsCompileOutcome::Ok(out)] = outcomes.as_slice() else {
            return Err(format!("definition fixture `{source_path}` failed").into());
        };
        let arr = Value::Array(out.artifacts.clone());
        let actual = if *compact_golden {
            format!("{}\n", compact_canonical_json(&arr)?)
        } else {
            canonical_json(&arr)?
        };
        assert_eq!(
            actual,
            std::fs::read_to_string(golden_path)?,
            "{source_path}"
        );
    }

    let ValueSchemasCompileOutcome::Ok { schemas } =
        compile_value_schemas_program(&checker, &program, closed_vpath, CompilerLimits::default())?
    else {
        return Err("closed.source.ts failed to compile value schemas".into());
    };
    let schema_map: Map<_, _> = schemas.into_iter().map(|(k, s)| (k, s.to_json())).collect();
    assert_eq!(
        canonical_json(&Value::Object(schema_map))?,
        std::fs::read_to_string(schema_dir.join("closed.schemas.json"))?
    );
    Ok(())
}

#[test]
fn oracle_golden_questions_and_dashboards_parity_matches_ts_compiler()
-> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let checker = ProfileChecker::new(profile.clone());
    let (root, mut vfs) = mount_pinned_packages(&profile)?;
    let (q_vpath, d_vpath) = (
        "/tools/norn-ts/fixtures/questions/scrap-yield.ts",
        "/tools/norn-ts/fixtures/dashboards/refinery.ts",
    );
    vfs.add_file(
        q_vpath,
        std::fs::read_to_string(root.join("fixtures/questions/scrap-yield.ts"))?,
    )?;
    vfs.add_file(
        d_vpath,
        std::fs::read_to_string(root.join("fixtures/dashboards/refinery.ts"))?,
    )?;
    let program = AuthoringProgram::new(vfs, &[q_vpath, d_vpath], profile)?
        .with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);
    let QuestionsCompileOutcome::Ok { questions } = compile_questions_program(
        &checker,
        &program,
        q_vpath,
        CompilerLimits::default(),
        false,
    )?
    else {
        return Err("scrap-yield.ts failed".into());
    };
    assert_eq!(
        format!("{}\n", compact_canonical_json(&Value::Array(questions))?),
        std::fs::read_to_string(root.join("fixtures/questions/scrap-yield.question.json"))?
    );
    let DashboardsCompileOutcome::Ok { dashboards } =
        compile_dashboards_program(&checker, &program, d_vpath, CompilerLimits::default())?
    else {
        return Err("refinery.ts failed".into());
    };
    let expected: Value = serde_json::from_str(&std::fs::read_to_string(
        root.join("fixtures/dashboards/refinery.dashboard.json"),
    )?)?;
    assert_eq!(Value::Array(dashboards), expected);
    Ok(())
}

#[test]
fn oracle_compiler_rejection_parity_preserves_profile_and_schema_refusals()
-> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let checker = ProfileChecker::new(profile.clone());
    let (ts_root, mut vfs) = mount_pinned_packages(&profile)?;
    let corpus_dir = ts_root.join("corpus");
    mount_ts_dir(&mut vfs, &corpus_dir.join("support"), "/corpus/support")?;
    let reject_names = mount_ts_dir(&mut vfs, &corpus_dir.join("reject"), "/corpus/reject")?;
    let (invalid_dir, invalid_closed_dir) = (
        ts_root.join("fixtures/schema/invalid"),
        ts_root.join("fixtures/schema/invalid-closed"),
    );
    let invalid_names = mount_ts_dir(&mut vfs, &invalid_dir, "/schema/invalid")?;
    let invalid_closed_names =
        mount_ts_dir(&mut vfs, &invalid_closed_dir, "/schema/invalid-closed")?;
    let reject_paths: Vec<_> = reject_names
        .iter()
        .map(|n| format!("/corpus/reject/{n}"))
        .collect();
    let flow_reject_slices: Vec<_> = reject_paths.iter().map(String::as_str).collect();
    let schema_paths: Vec<_> = [
        ("/schema/invalid", &invalid_names),
        ("/schema/invalid-closed", &invalid_closed_names),
    ]
    .into_iter()
    .flat_map(|(p, ns)| ns.iter().map(move |n| format!("{p}/{n}")))
    .collect();
    let roots: Vec<_> = flow_reject_slices
        .iter()
        .copied()
        .chain(schema_paths.iter().map(String::as_str))
        .collect();
    let program = AuthoringProgram::new(vfs, &roots, profile)?
        .with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);
    for (name, outcome) in reject_names.iter().zip(compile_flow_program(
        &checker,
        &program,
        &flow_reject_slices,
        &FlowCompileOptions::default(),
    )?) {
        let FlowCompileOutcome::Err { diagnostics } = outcome else {
            return Err(format!("reject corpus `{name}` compiled").into());
        };
        assert!(!diagnostics.is_empty(), "{name}");
    }
    for name in &invalid_names {
        let (vpath, expected_code) = (
            format!("/schema/invalid/{name}"),
            expected_code_header(&invalid_dir.join(name))?,
        );
        let outcomes = compile_definitions_program(&checker, &program, &[vpath.as_str()], |_| {
            def_opts(format!("tools/norn-ts/fixtures/schema/invalid/{name}"))
        })?;
        let [DefinitionsCompileOutcome::Err { diagnostics }] = outcomes.as_slice() else {
            return Err(format!("invalid schema `{name}` compiled").into());
        };
        assert!(
            diagnostics.iter().any(|d| d.code == expected_code),
            "{name}: {diagnostics:?}"
        );
        assert!(diagnostics.iter().all(|d| d.start.line > 0));
    }
    for name in &invalid_closed_names {
        let (vpath, expected_code) = (
            format!("/schema/invalid-closed/{name}"),
            expected_code_header(&invalid_closed_dir.join(name))?,
        );
        let ValueSchemasCompileOutcome::Err { diagnostics } = compile_value_schemas_program(
            &checker,
            &program,
            vpath.as_str(),
            CompilerLimits::default(),
        )?
        else {
            return Err(format!("invalid-closed `{name}` compiled").into());
        };
        assert!(
            diagnostics.iter().any(|d| d.code == expected_code),
            "{name}: {diagnostics:?}"
        );
    }
    Ok(())
}

proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(3))]
    #[test]
    fn batch_compile_accounts_node_budget_per_module_not_across_unrelated_modules(generated in 90_usize..110) {
        let check = || -> Result<(), Box<dyn std::error::Error>> {
            use std::fmt::Write as _;
            let profile = Profile::load()?;
            let checker = ProfileChecker::new(profile.clone());
            let (_, mut vfs) = mount_pinned_packages(&profile)?;
            let mut paths = Vec::with_capacity(generated);
            for idx in 0_usize..generated {
                let path = format!("/batch/mod_{idx}.ts");
                let src = format!(
                    "import {{ Schema }} from \"effect\"\nimport {{ Norn }} from \"@norn/authoring\"\nexport const E{idx} = Norn.type({{ name: \"batch.E{idx}\", title: \"E{idx}\", version: \"0.1.0\", properties: Schema.Struct({{ id: Schema.String }}), identity: [\"id\"] }})\n"
                );
                vfs.add_file(&path, src)?;
                paths.push(path);
            }
            let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
            let program =
                AuthoringProgram::new(vfs, &refs, profile.clone())?.with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);
            let tight = CompilerLimits { max_nodes: 250, max_modules: 4, ..CompilerLimits::default() };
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
            assert_eq!(outcomes.len(), generated);
            assert!(outcomes.iter().all(|o| matches!(o, DefinitionsCompileOutcome::Ok(_))), "{outcomes:?}");
            let (_, mut big_vfs) = mount_pinned_packages(&profile)?;
            let mut big_src = String::from(
                "import { Schema } from \"effect\"\nimport { Norn } from \"@norn/authoring\"\nexport const Big = Norn.type({ name: \"batch.Big\", title: \"Big\", version: \"0.1.0\", properties: Schema.Struct({ id: Schema.String",
            );
            for idx in 0_usize..80 {
                write!(big_src, ", f{idx}: Schema.String")?;
            }
            big_src.push_str(" }), identity: [\"id\"] })\n");
            big_vfs.add_file("/batch/big.ts", big_src)?;
            let big_res =
                compile_definitions_vfs(&checker, big_vfs, &["/batch/big.ts"], Some(PINNED_EFFECT_DIST_PREFIX), opts)?;
            let Some(DefinitionsCompileOutcome::Err { diagnostics }) = big_res.first() else {
                return Err("oversized single module must still refuse with NORN-FLOW-UNBOUNDED".into());
            };
            assert!(diagnostics.iter().any(|d| d.code == "NORN-FLOW-UNBOUNDED"), "{diagnostics:?}");
            Ok(())
        };
        check().expect("boundary law");
    }
}

#[test]
fn oracle_object_definitions_match_explicit_artifacts() -> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let (root, mut vfs) = mount_pinned_packages(&profile)?;
    let dir = root.join("fixtures/object");
    let concise = std::fs::read_to_string(dir.join("concise.ts"))?;
    let explicit = std::fs::read_to_string(dir.join("explicit.ts"))?;
    let cases = object_parity_cases(&concise, explicit)?;
    vfs.add_file("/concise.ts", concise)?;
    for name in ["workflow.ts", "example.ts", "governed.ts"] {
        vfs.add_file(
            &format!("/{name}"),
            std::fs::read_to_string(dir.join(name))?,
        )?;
    }
    let imports = vfs.add_file("/imports.ts", "import { Money } from \"@norn/units\"\nimport { defineTrait } from \"@norn/traits\"\nexport const Amount = Money")?;
    let ledger = vfs.add_file("/ledger.ts", include_str!("fixtures/decimal-ledger.ts"))?;
    let checker = ProfileChecker::new(profile.clone());
    let mut paths = Vec::new();
    for (i, s) in cases.into_iter().enumerate() {
        paths.push(vfs.add_file(&format!("/case{i}.ts"), s)?);
    }
    let refs: Vec<_> = paths.iter().map(String::as_str).collect();
    let probes = ["/example.ts", "/governed.ts", &imports, &ledger];
    let mut roots = refs.clone();
    roots.push("/workflow.ts");
    roots.extend(probes);
    let program = AuthoringProgram::new(vfs, &roots, profile)?
        .with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);
    let flow = compile_flow_program(
        &checker,
        &program,
        &["/workflow.ts"],
        &FlowCompileOptions::default(),
    )?;
    let [FlowCompileOutcome::Ok(output)] = flow.as_slice() else {
        return Err(format!("{flow:?}").into());
    };
    assert!(canonical_json(&Value::Array(output.artifacts.clone()))?.contains("demo.item.approve"));
    let def_opts = |_: &str| DefinitionsCompileOptions::default();
    let probe = compile_definitions_program(&checker, &program, &probes, def_opts)?;
    let [
        DefinitionsCompileOutcome::Ok(example),
        DefinitionsCompileOutcome::Ok(gov),
        DefinitionsCompileOutcome::Ok(imports),
        DefinitionsCompileOutcome::Ok(ledger),
    ] = probe.as_slice()
    else {
        return Err(format!("{probe:?}").into());
    };
    assert_eq!(example.examples[0].given["id"], "demo.item.approve");
    assert_eq!(imports.artifacts.len(), 0);
    verify_definition_fragments([&gov.artifacts, &ledger.artifacts])?;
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

fn verify_definition_fragments(artifacts: [&[Value]; 2]) -> Result<(), Box<dyn std::error::Error>> {
    let (governance, ledger) = include_str!("fixtures/definition-fragments.txt")
        .split_once("\n\n")
        .ok_or("expected governance and ledger fragments")?;
    for (artifacts, fragments) in artifacts.into_iter().zip([governance, ledger]) {
        let output = compact_canonical_json(&Value::Array(artifacts.to_vec()))?;
        for fragment in fragments.lines() {
            assert!(output.contains(fragment), "missing {fragment}");
        }
    }
    Ok(())
}

fn object_parity_cases(concise: &str, explicit: String) -> Result<Vec<String>, serde_json::Error> {
    let mut cases = vec![
        explicit,
        concise.to_owned(),
        concise.replace(
            "marked(B).additive().default(0).marked(A).optional().marked(B)",
            "optional().marked(A).default(0).additive().marked(B)",
        ),
    ];
    let pairs: Vec<(String, String)> =
        serde_json::from_str(include_str!("fixtures/object-parity-mutations.json"))?;
    for (from, to) in pairs {
        cases.push(concise.replace(&from, &to));
    }
    Ok(cases)
}
