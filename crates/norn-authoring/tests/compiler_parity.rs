use std::{
    collections::BTreeMap,
    fs::read_to_string as read,
    path::{Path, PathBuf},
};

use super::support::{assert_hegel, mount_pinned_packages, mount_ts_dir};

use norn_authoring::{
    self as na, AuthoringProgram, BoundedVfs, CompilerLimits, DashboardsCompileOutcome as DashOut,
    DefinitionsCompileOptions as DefOpts, DefinitionsCompileOutcome as DefOut, EnvelopeOptions,
    FlowCompileOptions as FlowOpts, FlowCompileOutcome as FlowOut, FlowCompileOutput,
    LimitsEnvelope, LimitsProfile, PENDING_SOURCE_SHA256, PINNED_EFFECT_DIST_PREFIX, Profile,
    ProfileChecker, ProfileDiagnostic, QuestionsCompileOutcome as QOut,
    ValueSchemasCompileOutcome as VsOut, canonical_json, compact_canonical_json,
};
use norn_testkit::hegel::generators::{from_regex, integers, permutations};
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};
fn digest(text: &str) -> String {
    format!("{:x}\n", Sha256::digest(text.as_bytes()))
}

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;
pub(super) fn env_opts(env: &str, org: &str, src: &str) -> EnvelopeOptions {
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
    let err = || format!("no header: {}", path.display()).into();
    read(path)?
        .lines()
        .find_map(|l| l.trim().strip_prefix("// expect: ").map(str::trim))
        .map(str::to_owned)
        .ok_or_else(err)
}
pub(super) fn setup() -> Res<(Profile, ProfileChecker, PathBuf, BoundedVfs)> {
    let profile = Profile::load()?;
    let (root, vfs) = mount_pinned_packages(&profile)?;
    Ok((profile.clone(), ProfileChecker::new(profile), root, vfs))
}
pub(super) fn pinned(vfs: BoundedVfs, roots: &[&str], p: Profile) -> Res<AuthoringProgram> {
    Ok(AuthoringProgram::new(vfs, roots, p)?.with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX))
}
fn one_flow(
    c: &ProfileChecker,
    p: &AuthoringProgram,
    v: &str,
    o: &FlowOpts,
) -> Res<FlowCompileOutput> {
    match na::compile_flow_program(c, p, &[v], o)?.into_iter().next() {
        Some(FlowOut::Ok(out)) => Ok(*out),
        _ => Err(format!("flow `{v}` failed").into()),
    }
}
fn assert_code(diags: &[ProfileDiagnostic], code: &str, label: &str) {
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
        assert_code(diagnostics, "NORN-FLOW-LITERAL", "inexact");
        Ok(())
    });
}
#[test]
fn ts_fixtures_compile_to_their_goldens_under_any_tool_root() {
    assert_hegel(3, |tc| {
        let t = format!(
            "/{}/norn-ts",
            tc.draw(from_regex("[a-z]{1,8}").fullmatch(true))
        );
        let (profile, checker, root, mut vfs) = setup()?;
        for sub in ["flows", "vertical"] {
            let support = format!("fixtures/{sub}/support");
            mount_ts_dir(&mut vfs, &root.join(&support), &format!("{t}/{support}"))?;
        }
        let flows = "sequence route typed-failure retry-timer terminal-fact".split_whitespace();
        let defs = "definitions/crm definitions/jewelry-pricing definitions/pack schema/invoice schema/precision";
        let extra = "vertical/route-message.source.ts schema/closed.source.ts questions/scrap-yield.ts dashboards/refinery.ts";
        let at = |rel: &str| format!("{t}/fixtures/{rel}");
        let golden = |rel: &str| read(root.join("fixtures").join(rel));
        let mut paths = Vec::new();
        let stems = flows
            .clone()
            .map(|n| format!("flows/{n}"))
            .chain(defs.split_whitespace().map(str::to_owned));
        for rel in stems
            .map(|s| format!("{s}.source.ts"))
            .chain(extra.split_whitespace().map(str::to_owned))
        {
            paths.push(vfs.add_file(&at(&rel), golden(&rel)?)?);
        }
        let roots: Vec<&str> = paths.iter().map(String::as_str).collect();
        let program = pinned(vfs, &roots, profile)?;
        let envelope = LimitsEnvelope {
            max_commands: 16,
            max_events: 16,
            max_output_bytes: 65_536,
            max_timers: 16,
        };
        let budget = LimitsProfile {
            id: "norn.limits".into(),
            version: 1,
            envelope,
        };
        for name in flows {
            let src = format!("tools/norn-ts/fixtures/flows/{name}.flow.ts");
            let opts = FlowOpts {
                envelope: env_opts("dev", "org_demo", &src),
                include_flow_source_map: true,
                tool_root: t.clone(),
                ..FlowOpts::default()
            };
            let vp = at(&format!("flows/{name}.source.ts"));
            let out = one_flow(&checker, &program, &vp, &opts)?;
            let actual = canonical_json(&Value::Array(out.artifacts.clone()))?;
            let rerun = one_flow(&checker, &program, &vp, &opts)?;
            let repeat = canonical_json(&Value::Array(rerun.artifacts))?;
            let pin = golden(&format!("flows/{name}.ir.sha256"))?;
            assert_eq!(digest(&actual), pin, "{name}");
            assert_eq!(repeat, actual, "{name}");
            let limits = na::flow_limits(&out.definition, &out.artifacts, &budget);
            let checks = &limits.checks;
            assert!(checks.iter().all(|c| c.ok), "{name}: {checks:?}");
            assert!(na::render_flow_limits(&[limits]).contains(&out.definition.meta.id));
        }
        check_reports(&checker, &program, &t, &root, defs)
    });
}
fn check_reports(
    checker: &ProfileChecker,
    program: &AuthoringProgram,
    t: &str,
    root: &Path,
    defs: &str,
) -> Res {
    let at = |s: &str| format!("{t}/fixtures/{s}");
    let fixture = |s: &str| read(root.join("fixtures").join(s));
    let lim = CompilerLimits::default();
    let vsrc = "tools/norn-ts/fixtures/vertical/route-message.source.ts";
    let options = FlowOpts {
        envelope: env_opts("main", "tenant_acme", vsrc),
        tool_root: t.to_owned(),
        ..FlowOpts::default()
    };
    let path = at("vertical/route-message.source.ts");
    let vert = one_flow(checker, program, &path, &options)?;
    assert_eq!(
        digest(&canonical_json(&Value::Array(vert.artifacts))?),
        fixture("vertical/route-message.ir.sha256")?
    );
    let mut compiled = Map::new();
    for stem in defs.split_whitespace() {
        let mut opts = def_opts(&format!("tools/norn-ts/fixtures/{stem}.source.ts"));
        t.clone_into(&mut opts.tool_root);
        let vp = at(&format!("{stem}.source.ts"));
        let out =
            na::compile_definitions_program(checker, program, &[vp.as_str()], |_| opts.clone())?;
        let [DefOut::Ok(out)] = out.as_slice() else {
            return Err(format!("{stem}: {out:?}").into());
        };
        let arr = Value::Array(out.artifacts.clone());
        if stem.ends_with("crm") {
            assert_eq!(canonical_json(&arr)?, fixture("definitions/crm.ir.json")?);
        }
        if stem.contains("jewelry") {
            let txt = format!("{}\n", compact_canonical_json(&arr)?);
            assert_eq!(txt, fixture("definitions/jewelry-pricing.ir.json")?);
        }
        if stem.starts_with("schema/") {
            let source = fixture(&format!("{stem}.source.ts"))?;
            let entity = out.artifacts.last().ok_or("schema")?;
            let props = entity
                .pointer("/payload/objectType/properties")
                .and_then(Value::as_array)
                .ok_or("properties")?;
            let defaults = source.split_once("defaults: {").ok_or("defaults")?.1;
            for entry in defaults.split_once('}').ok_or("defaults")?.0.split(',') {
                let (name, value) = entry.split_once(':').ok_or("default")?;
                let field = props
                    .iter()
                    .find(|f| f["id"] == name.trim())
                    .ok_or("field")?;
                let actual = field["default"].to_string();
                assert_eq!(actual.trim_matches('"'), value.trim().trim_matches('"'));
            }
        }
        compiled.insert(stem.to_owned(), arr);
    }
    let compiled = Value::Object(compiled);
    let list = |path| compiled.pointer(path).and_then(Value::as_array);
    let crm = list("/definitions~1crm").ok_or("crm")?;
    let refs = list("/definitions~1pack/0/payload/artifacts").ok_or("refs")?;
    let eq = |x: &Value, y: &Value| {
        y["artifactId"] == x["artifactId"] && y["kind"] == x["kind"] && y["version"] == x["version"]
    };
    assert!(refs.len() == 5 && refs.iter().take(4).all(|x| crm.iter().any(|y| eq(x, y))));
    let questions = |path| na::compile_questions_program(checker, program, &at(path), lim, false);
    let (
        VsOut::Ok { schemas },
        QOut::Ok { questions: sq },
        QOut::Ok { questions: rq },
        DashOut::Ok { dashboards },
    ) = (
        na::compile_value_schemas_program(checker, program, &at("schema/closed.source.ts"), lim)?,
        questions("questions/scrap-yield.ts")?,
        questions("dashboards/refinery.ts")?,
        na::compile_dashboards_program(checker, program, &at("dashboards/refinery.ts"), lim)?,
    )
    else {
        return Err("schema/query/dash failed".into());
    };
    let closed: Map<_, _> = schemas.into_iter().map(|(k, s)| (k, s.to_json())).collect();
    assert_eq!(closed.len(), 7);
    assert_eq!(closed.get("LineAlias"), closed.get("Line"));
    assert_eq!(closed.get("Code"), closed.get("Plain"));
    let ([scrap_q], [dash]) = (sq.as_slice(), dashboards.as_slice()) else {
        return Err("count".into());
    };
    let tiles = dash["tiles"].as_array().ok_or("tiles")?;
    assert!(tiles.len() == 3 && tiles.iter().all(|x| rq.iter().any(|q| q == &x["question"])));
    let mut renamed = tiles.last().ok_or("missing tile")?["question"].clone();
    *renamed.get_mut("name").ok_or("tile name")? = scrap_q.get("name").ok_or("scrap name")?.clone();
    assert_eq!(renamed, *scrap_q);
    Ok(())
}
#[test]
fn schema_refusals_keep_their_codes_under_any_mount_root() {
    assert_hegel(3, |tc| {
        let t = format!("/{}", tc.draw(from_regex("[a-z]{1,8}").fullmatch(true)));
        let (profile, checker, root, mut vfs) = setup()?;
        let (inv_dir, closed_dir) = (
            root.join("fixtures/schema/invalid"),
            root.join("fixtures/schema/invalid-closed"),
        );
        let inv: Vec<String> = mount_ts_dir(&mut vfs, &inv_dir, &format!("{t}/invalid"))?
            .into_iter()
            .map(|n| format!("{t}/invalid/{n}"))
            .collect();
        let closed: Vec<String> = mount_ts_dir(&mut vfs, &closed_dir, &format!("{t}/closed"))?
            .into_iter()
            .map(|n| format!("{t}/closed/{n}"))
            .collect();
        let roots: Vec<&str> = inv.iter().chain(&closed).map(String::as_str).collect();
        let (program, lim) = (pinned(vfs, &roots, profile)?, CompilerLimits::default());
        for vp in &inv {
            let name = vp.rsplit('/').next().ok_or("name")?;
            let src = format!("tools/norn-ts/fixtures/schema/invalid/{name}");
            let out = na::compile_definitions_program(&checker, &program, &[vp.as_str()], |_| {
                def_opts(&src)
            })?;
            let [DefOut::Err { diagnostics }] = out.as_slice() else {
                return Err(format!("`{name}` compiled").into());
            };
            assert_code(diagnostics, &expected_code(&inv_dir.join(name))?, name);
            assert!(diagnostics.iter().all(|d| d.start.line > 0));
        }
        for vp in &closed {
            let name = vp.rsplit('/').next().ok_or("name")?;
            let VsOut::Err { diagnostics } =
                na::compile_value_schemas_program(&checker, &program, vp, lim)?
            else {
                return Err(format!("`{name}` compiled").into());
            };
            assert_code(&diagnostics, &expected_code(&closed_dir.join(name))?, name);
        }
        Ok(())
    });
}
#[test]
fn batch_compile_accounts_node_budget_per_module_not_across_unrelated_modules() {
    assert_hegel(3, |tc| {
        use std::fmt::Write as _;
        let generated = tc.draw(integers::<usize>().min_value(90).max_value(109));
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
        assert_code(diagnostics, "NORN-FLOW-UNBOUNDED", "big");
        Ok(())
    });
}
#[test]
fn object_modifier_order_never_changes_the_explicit_artifacts() {
    assert_hegel(3, |tc| {
        let modifiers = [
            "optional()",
            "marked(A)",
            "default(0)",
            "additive()",
            "marked(B)",
        ];
        let order = tc.draw(permutations(modifiers.to_vec()));
        let (profile, checker, root, mut vfs) = setup()?;
        let dir = root.join("fixtures/object");
        let concise = read(dir.join("concise.ts"))?;
        let mut cases = vec![
            read(dir.join("explicit.ts"))?,
            concise.clone(),
            concise.replace(
                "marked(B).additive().default(0).marked(A).optional().marked(B)",
                &order.join("."),
            ),
        ];
        let pairs: Vec<(String, String)> =
            serde_json::from_str(include_str!("fixtures/object-parity-mutations.json"))?;
        cases.extend(pairs.into_iter().map(|(a, b)| concise.replace(&a, &b)));
        let mut paths = Vec::new();
        for (i, s) in cases.into_iter().enumerate() {
            paths.push(vfs.add_file(&format!("/case{i}.ts"), s)?);
        }
        let refs: Vec<&str> = paths.iter().map(String::as_str).collect();
        let program = pinned(vfs, &refs, profile)?;
        let dopts = |_: &str| DefOpts::default();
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
            let bytes = canonical_json(&Value::Array(output.artifacts))?;
            assert_eq!(
                &bytes,
                expected.get_or_insert_with(|| bytes.clone()),
                "{order:?}"
            );
        }
        Ok(())
    });
}
