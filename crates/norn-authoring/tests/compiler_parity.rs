//! Golden parity and standalone native compiler integration tests for `norn-authoring`.

use std::collections::BTreeMap;
use std::fs::read_to_string as read;
use std::path::{Path, PathBuf};

use super::support::{assert_hegel, assert_oracle, mount_pinned_packages, mount_ts_dir};

use norn_authoring::{
    self as na, AuthoringProgram, BoundedVfs, CompilerLimits, DashboardsCompileOutcome as DashOut,
    DefinitionsCompileOptions as DefOpts, DefinitionsCompileOutcome as DefOut, EnvelopeOptions,
    FlowCompileOptions as FlowOpts, FlowCompileOutcome as FlowOut, FlowCompileOutput,
    LimitsEnvelope, LimitsProfile, PENDING_SOURCE_SHA256, PINNED_EFFECT_DIST_PREFIX, Profile,
    ProfileChecker, ProfileDiagnostic, QuestionsCompileOutcome as QOut,
    ValueSchemasCompileOutcome as VsOut, canonical_json, compact_canonical_json,
};
use norn_testkit::hegel::generators::{from_regex, integers};
use serde_json::{Map, Value};

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn env_opts(env: &str, org: &str, src: &str) -> EnvelopeOptions {
    let scope = BTreeMap::from([
        ("environmentId".into(), env.into()),
        ("orgId".into(), org.into()),
    ]);
    EnvelopeOptions {
        scope,
        source_path: src.to_owned(),
        registry_package_path: None,
    }
}

fn def_opts(src: &str) -> DefOpts {
    DefOpts {
        envelope: env_opts("dev", "org_demo", src),
        ..DefOpts::default()
    }
}

fn expected_code(path: &Path) -> Res<String> {
    let strip = |l: &str| l.trim().strip_prefix("// expect: ").map(str::trim);
    read(path)?
        .lines()
        .find_map(strip)
        .map(str::to_owned)
        .ok_or_else(|| format!("{} has no `// expect: CODE` header", path.display()).into())
}

fn setup() -> Res<(Profile, ProfileChecker, PathBuf, BoundedVfs)> {
    let profile = Profile::load()?;
    let (root, vfs) = mount_pinned_packages(&profile)?;
    Ok((profile.clone(), ProfileChecker::new(profile), root, vfs))
}

fn pinned(vfs: BoundedVfs, roots: &[&str], p: Profile) -> Res<AuthoringProgram> {
    Ok(AuthoringProgram::new(vfs, roots, p)?.with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX))
}

fn one_flow(
    c: &ProfileChecker,
    p: &AuthoringProgram,
    v: &str,
    o: &FlowOpts,
) -> Res<FlowCompileOutput> {
    match na::compile_flow_program(c, p, &[v], o)?.into_iter().next() {
        Some(FlowOut::Ok(out)) => Ok(out),
        _ => Err(format!("flow `{v}` failed").into()),
    }
}

fn has_code(diags: &[ProfileDiagnostic], code: &str, label: &str) {
    assert!(diags.iter().any(|d| d.code == code), "{label}: {diags:?}");
}

#[test]
fn standalone_definitions_and_source_schema_binding_without_effect_package() {
    assert_hegel(3, |tc| {
        let generated = tc.draw(from_regex("/app/defs[a-z]{4}[.]ts").fullmatch(true));
        let checker = ProfileChecker::new(Profile::load()?);
        let mut vfs = BoundedVfs::default();
        let paths = [generated.as_str(), "/app/inexact.ts"];
        let [defs_p, inexact_p] = paths;
        vfs.add_file(defs_p, include_str!("fixtures/standalone-defs.ts"))?;
        vfs.add_file(inexact_p, include_str!("fixtures/standalone-inexact.ts"))?;
        let opts = |f: &str| def_opts(f.trim_start_matches('/'));
        let outcomes = na::compile_definitions_vfs(&checker, vfs, &paths, None, opts)?;
        let [DefOut::Ok(ok), DefOut::Err { diagnostics }] = outcomes.as_slice() else {
            return Err(format!("unexpected outcomes: {outcomes:?}").into());
        };
        assert!(ok.artifacts.len() == 3 && ok.warnings.is_empty());
        let by = |k| ok.artifacts.iter().find(|a| a["kind"] == k).unwrap();
        let sha = na::norn1_sha256(by("source_schema")).ok_or("source hash")?;
        let set_sha = na::norn1_sha256(by("setting")).ok_or("setting hash")?;
        assert!(sha != PENDING_SOURCE_SHA256 && set_sha != PENDING_SOURCE_SHA256);
        assert_eq!(by("mapping")["payload"]["source"]["sha256"], sha);
        assert_eq!(by("setting")["payload"]["value"], "0.12");
        has_code(diagnostics, "NORN-FLOW-LITERAL", "inexact");
        Ok(())
    });
}

#[test]
fn oracle_golden_flow_parity_matches_ts_compiler_and_limits() -> Res {
    let (profile, checker, root, mut vfs) = setup()?;
    for sub in ["flows", "vertical"] {
        let vp = format!("/tools/norn-ts/fixtures/{sub}/support");
        mount_ts_dir(&mut vfs, &root.join(format!("fixtures/{sub}/support")), &vp)?;
    }
    let names = "sequence route typed-failure retry-timer terminal-fact";
    let mut roots = Vec::with_capacity(6);
    for rel in names
        .split_whitespace()
        .map(|n| format!("fixtures/flows/{n}.source.ts"))
        .chain(["fixtures/vertical/route-message.source.ts".into()])
    {
        let vp = format!("/tools/norn-ts/{rel}");
        vfs.add_file(&vp, read(root.join(rel))?)?;
        roots.push(vp);
    }
    let slices: Vec<&str> = roots.iter().map(String::as_str).collect();
    let program = pinned(vfs, &slices, profile)?;
    let envelope = LimitsEnvelope {
        max_commands: 16,
        max_events: 16,
        max_output_bytes: 65_536,
        max_timers: 16,
    };
    let lim = LimitsProfile {
        id: "norn.limits".into(),
        version: 1,
        envelope,
    };
    for name in names.split_whitespace() {
        let vp = format!("/tools/norn-ts/fixtures/flows/{name}.source.ts");
        let src = format!("tools/norn-ts/fixtures/flows/{name}.flow.ts");
        let opts = FlowOpts {
            envelope: env_opts("dev", "org_demo", &src),
            include_flow_source_map: true,
            tool_root: "/tools/norn-ts".into(),
            ..FlowOpts::default()
        };
        let out = one_flow(&checker, &program, &vp, &opts)?;
        let actual = canonical_json(&Value::Array(out.artifacts.clone()))?;
        let golden = read(root.join(format!("fixtures/flows/{name}.ir.json")))?;
        let repeat = canonical_json(&Value::Array(
            one_flow(&checker, &program, &vp, &opts)?.artifacts,
        ))?;
        assert_oracle!(name, &actual, &golden);
        assert_eq!(repeat, actual, "{name}");
        let limits = na::flow_limits(&out.definition, &out.artifacts, &lim);
        assert!(
            limits.checks.iter().all(|c| c.ok),
            "{name}: {:?}",
            limits.checks
        );
        assert!(na::render_flow_limits(&[limits]).contains(&out.definition.meta.id));
    }
    let vert = "/tools/norn-ts/fixtures/vertical/route-message.source.ts";
    let vopts = FlowOpts {
        envelope: env_opts("main", "tenant_acme", vert.trim_start_matches('/')),
        tool_root: "/tools/norn-ts".into(),
        ..FlowOpts::default()
    };
    let vout = canonical_json(&Value::Array(
        one_flow(&checker, &program, vert, &vopts)?.artifacts,
    ))?;
    assert_oracle!(
        vert,
        vout,
        read(root.join("fixtures/vertical/route-message.ir.json"))?
    );
    Ok(())
}

#[test]
fn oracle_golden_definitions_and_schema_parity_matches_ts_compiler() -> Res {
    let (profile, checker, root, mut vfs) = setup()?;
    let cases = [
        ("definitions/crm", false),
        ("definitions/jewelry-pricing", true),
        ("definitions/pack", false),
        ("schema/invoice", false),
        ("schema/precision", false),
    ];
    let closed = "/tools/norn-ts/fixtures/schema/closed.source.ts";
    vfs.add_file(closed, read(root.join("fixtures/schema/closed.source.ts"))?)?;
    let mut vpaths = vec![closed.to_owned()];
    for (stem, _) in cases {
        let vp = format!("/tools/norn-ts/fixtures/{stem}.source.ts");
        vfs.add_file(&vp, read(root.join(format!("fixtures/{stem}.source.ts")))?)?;
        vpaths.push(vp);
    }
    let roots: Vec<&str> = vpaths.iter().map(String::as_str).collect();
    let program = pinned(vfs, &roots, profile)?;
    for ((stem, compact), vp) in cases.into_iter().zip(roots.iter().skip(1)) {
        let mut opts = def_opts(vp.trim_start_matches('/'));
        opts.tool_root = "/tools/norn-ts".into();
        let out = na::compile_definitions_program(&checker, &program, &[*vp], |_| opts.clone())?;
        let [DefOut::Ok(out)] = out.as_slice() else {
            return Err(format!("`{stem}` failed").into());
        };
        let arr = Value::Array(out.artifacts.clone());
        let actual = if compact {
            format!("{}\n", compact_canonical_json(&arr)?)
        } else {
            canonical_json(&arr)?
        };
        assert_oracle!(
            stem,
            actual,
            read(root.join(format!("fixtures/{stem}.ir.json")))?
        );
    }
    let lim = CompilerLimits::default();
    let VsOut::Ok { schemas } = na::compile_value_schemas_program(&checker, &program, closed, lim)?
    else {
        return Err("closed.source.ts failed".into());
    };
    let map: Map<_, _> = schemas.into_iter().map(|(k, s)| (k, s.to_json())).collect();
    assert_oracle!(
        closed,
        canonical_json(&Value::Object(map))?,
        read(root.join("fixtures/schema/closed.schemas.json"))?
    );
    Ok(())
}

#[test]
fn oracle_golden_questions_and_dashboards_parity_matches_ts_compiler() -> Res {
    let (profile, checker, root, mut vfs) = setup()?;
    let (q_rel, d_rel) = (
        "fixtures/questions/scrap-yield.ts",
        "fixtures/dashboards/refinery.ts",
    );
    let (q, d) = (
        format!("/tools/norn-ts/{q_rel}"),
        format!("/tools/norn-ts/{d_rel}"),
    );
    vfs.add_file(&q, read(root.join(q_rel))?)?;
    vfs.add_file(&d, read(root.join(d_rel))?)?;
    let (program, lim) = (
        pinned(vfs, &[q.as_str(), d.as_str()], profile)?,
        CompilerLimits::default(),
    );
    let QOut::Ok { questions } = na::compile_questions_program(&checker, &program, &q, lim, false)?
    else {
        return Err("scrap-yield.ts failed".into());
    };
    let q_out = format!("{}\n", compact_canonical_json(&Value::Array(questions))?);
    assert_oracle!(
        q_rel,
        q_out,
        read(root.join("fixtures/questions/scrap-yield.question.json"))?
    );
    let DashOut::Ok { dashboards } = na::compile_dashboards_program(&checker, &program, &d, lim)?
    else {
        return Err("refinery.ts failed".into());
    };
    let want: Value = serde_json::from_str(&read(
        root.join("fixtures/dashboards/refinery.dashboard.json"),
    )?)?;
    assert_oracle!(d_rel, Value::Array(dashboards), want);
    Ok(())
}

#[test]
fn oracle_compiler_rejection_parity_preserves_profile_and_schema_refusals() -> Res {
    let (profile, checker, root, mut vfs) = setup()?;
    mount_ts_dir(&mut vfs, &root.join("corpus/support"), "/corpus/support")?;
    let reject_names = mount_ts_dir(&mut vfs, &root.join("corpus/reject"), "/corpus/reject")?;
    let (inv_dir, closed_dir) = (
        root.join("fixtures/schema/invalid"),
        root.join("fixtures/schema/invalid-closed"),
    );
    let inv_names = mount_ts_dir(&mut vfs, &inv_dir, "/schema/invalid")?;
    let closed_names = mount_ts_dir(&mut vfs, &closed_dir, "/schema/invalid-closed")?;
    let mut all_paths = Vec::new();
    for (p, ns) in [
        ("/corpus/reject", &reject_names),
        ("/schema/invalid", &inv_names),
        ("/schema/invalid-closed", &closed_names),
    ] {
        all_paths.extend(ns.iter().map(|n| format!("{p}/{n}")));
    }
    let roots: Vec<&str> = all_paths.iter().map(String::as_str).collect();
    let flow_slices = roots.get(..reject_names.len()).ok_or("reject slice")?;
    let (program, lim) = (pinned(vfs, &roots, profile)?, CompilerLimits::default());
    let flow_res = na::compile_flow_program(&checker, &program, flow_slices, &FlowOpts::default())?;
    for (name, outcome) in reject_names.iter().zip(flow_res) {
        let FlowOut::Err { diagnostics } = outcome else {
            return Err(format!("`{name}` compiled").into());
        };
        assert!(!diagnostics.is_empty(), "{name}");
    }
    for name in &inv_names {
        let (vpath, src) = (
            format!("/schema/invalid/{name}"),
            format!("tools/norn-ts/fixtures/schema/invalid/{name}"),
        );
        let out = na::compile_definitions_program(&checker, &program, &[vpath.as_str()], |_| {
            def_opts(&src)
        })?;
        let [DefOut::Err { diagnostics }] = out.as_slice() else {
            return Err(format!("`{name}` compiled").into());
        };
        let want = expected_code(&inv_dir.join(name))?;
        assert_oracle!(name, diagnostics.iter().any(|d| d.code == want), true);
        assert!(diagnostics.iter().all(|d| d.start.line > 0));
    }
    for name in &closed_names {
        let vp = format!("/schema/invalid-closed/{name}");
        let VsOut::Err { diagnostics } =
            na::compile_value_schemas_program(&checker, &program, &vp, lim)?
        else {
            return Err(format!("`{name}` compiled").into());
        };
        let want = expected_code(&closed_dir.join(name))?;
        assert_oracle!(name, diagnostics.iter().any(|d| d.code == want), true);
    }
    Ok(())
}

#[test]
fn batch_compile_accounts_node_budget_per_module_not_across_unrelated_modules() {
    assert_hegel(3, |tc| {
        let generated = tc.draw(integers::<usize>().min_value(90).max_value(109));
        use std::fmt::Write as _;
        let (profile, checker, _, mut vfs) = setup()?;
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
        let program = pinned(vfs, &refs, profile.clone())?;
        let tight = CompilerLimits {
            max_nodes: 250,
            max_modules: 4,
            ..CompilerLimits::default()
        };
        let opts = |f: &str| DefOpts {
            limits: tight,
            ..def_opts(f.trim_start_matches('/'))
        };
        let outcomes = na::compile_definitions_program(&checker, &program, &refs, opts)?;
        assert!(
            outcomes.len() == generated && outcomes.iter().all(|o| matches!(o, DefOut::Ok(_))),
            "{outcomes:?}"
        );
        let (_, mut big_vfs) = mount_pinned_packages(&profile)?;
        let mut big = String::from(
            "import { Schema } from \"effect\"\nimport { Norn } from \"@norn/authoring\"\nexport const Big = Norn.type({ name: \"batch.Big\", title: \"Big\", version: \"0.1.0\", properties: Schema.Struct({ id: Schema.String",
        );
        for idx in 0_usize..80 {
            write!(big, ", f{idx}: Schema.String")?;
        }
        big.push_str(" }), identity: [\"id\"] })\n");
        big_vfs.add_file("/batch/big.ts", big)?;
        let res = na::compile_definitions_vfs(
            &checker,
            big_vfs,
            &["/batch/big.ts"],
            Some(PINNED_EFFECT_DIST_PREFIX),
            opts,
        )?;
        let Some(DefOut::Err { diagnostics }) = res.first() else {
            return Err("expected NORN-FLOW-UNBOUNDED".into());
        };
        has_code(diagnostics, "NORN-FLOW-UNBOUNDED", "big");
        Ok(())
    });
}

#[test]
fn oracle_object_definitions_match_explicit_artifacts() -> Res {
    let (profile, checker, root, mut vfs) = setup()?;
    let dir = root.join("fixtures/object");
    let concise = read(dir.join("concise.ts"))?;
    let mut cases = vec![
        read(dir.join("explicit.ts"))?,
        concise.clone(),
        concise.replace(
            "marked(B).additive().default(0).marked(A).optional().marked(B)",
            "optional().marked(A).default(0).additive().marked(B)",
        ),
    ];
    let pairs: Vec<(String, String)> =
        serde_json::from_str(include_str!("fixtures/object-parity-mutations.json"))?;
    cases.extend(pairs.into_iter().map(|(a, b)| concise.replace(&a, &b)));
    vfs.add_file("/concise.ts", concise)?;
    for name in ["workflow.ts", "example.ts", "governed.ts"] {
        vfs.add_file(&format!("/{name}"), read(dir.join(name))?)?;
    }
    let imports = vfs.add_file("/imports.ts", "import { Money } from \"@norn/units\"\nimport { defineTrait } from \"@norn/traits\"\nexport const Amount = Money")?;
    let ledger = vfs.add_file("/ledger.ts", include_str!("fixtures/decimal-ledger.ts"))?;
    let mut paths = Vec::new();
    for (i, s) in cases.into_iter().enumerate() {
        paths.push(vfs.add_file(&format!("/case{i}.ts"), s)?);
    }
    let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
    let probes = ["/example.ts", "/governed.ts", &imports, &ledger];
    let mut roots = refs.clone();
    roots.extend([
        "/workflow.ts",
        "/example.ts",
        "/governed.ts",
        &imports,
        &ledger,
    ]);
    let program = pinned(vfs, &roots, profile)?;
    let flow = one_flow(&checker, &program, "/workflow.ts", &FlowOpts::default())?;
    assert!(canonical_json(&Value::Array(flow.artifacts))?.contains("demo.item.approve"));
    let dopts = |_: &str| DefOpts::default();
    let probe = na::compile_definitions_program(&checker, &program, &probes, dopts)?;
    let [
        DefOut::Ok(ex),
        DefOut::Ok(gov),
        DefOut::Ok(imp),
        DefOut::Ok(led),
    ] = probe.as_slice()
    else {
        return Err(format!("{probe:?}").into());
    };
    assert!(ex.examples[0].given["id"] == "demo.item.approve" && imp.artifacts.is_empty());
    let (gf, lf) = include_str!("fixtures/definition-fragments.txt")
        .split_once("\n\n")
        .ok_or("fragments")?;
    for (arts, frags) in [(&gov.artifacts, gf), (&led.artifacts, lf)] {
        let out = compact_canonical_json(&Value::Array(arts.clone()))?;
        for frag in frags.lines() {
            assert!(out.contains(frag), "missing {frag}");
        }
    }
    let mut expected = None;
    for (i, outcome) in na::compile_definitions_program(&checker, &program, &refs, dopts)?
        .into_iter()
        .enumerate()
    {
        if i >= 3 {
            assert!(matches!(outcome, DefOut::Err { .. }), "case {i}");
            continue;
        }
        let DefOut::Ok(output) = outcome else {
            return Err(format!("case {i}: {outcome:?}").into());
        };
        let by = |id| {
            &output
                .artifacts
                .iter()
                .find(|a| a["artifactId"] == id)
                .unwrap()["payload"]
        };
        let (pins, labels) = (
            by("demo.bundle")["artifacts"].as_array().unwrap(),
            &by("demo.labels")["entries"],
        );
        assert!(
            labels[0]["target"]["lawId"] == "demo.Item.named"
                && labels[1]["target"]["ruleId"] == "demo.rule"
        );
        assert!(
            pins.len() == 8
                && pins.iter().any(
                    |p| p["artifactId"] == "demo.Item.entity.labels" && p["version"] == "2.1.0"
                )
        );
        let bytes = canonical_json(&Value::Array(output.artifacts))?;
        assert_oracle!(i, &bytes, expected.get_or_insert_with(|| bytes.clone()));
    }
    Ok(())
}
