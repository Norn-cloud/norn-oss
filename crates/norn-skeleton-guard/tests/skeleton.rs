mod common;

use common::{render, rules_of};

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use cargo_metadata::{Metadata, MetadataCommand};
use hegel::generators as gs;
use hegel::{Database, HealthCheck, Hegel, Settings, TestCase};
use norn_skeleton_guard::{
    CrateRule, GUARD_CRATE, KNOWN_EDGE_VIOLATIONS, KNOWN_THIRD_PARTY_VIOLATIONS, RAW_JSON_BYTE_FNS,
    RETIRED_ZEN_CRATES, RING0_FORBIDDEN_EVALUATORS, RING0_FORBIDDEN_PREFIXES, RING0_IO_CRATES,
    Ring, SINGLE_OWNER, Violation, ZenPin, check_baseline_against, check_declared_dependencies,
    check_dependencies, check_ring0_io_free, check_validators_against, check_zen_packages,
    crate_rule, crates, pub_validate_fns, raw_json_byte_calls,
};
use serde_json::{Value, json};

const CRATES_IO: &str = "registry+https://github.com/rust-lang/crates.io-index";
const FORK_SOURCE: &str = "git+https://example.invalid/zen-fork?tag=norn-v2.0.1-12";

fn settings(cases: u64) -> Settings {
    Settings::new()
        .test_cases(cases)
        .database(Database::Disabled)
        .suppress_health_check([HealthCheck::TooSlow])
}

fn workspace_root() -> std::io::Result<PathBuf> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
}

fn metadata(resolved: bool) -> Result<Metadata, Box<dyn std::error::Error>> {
    let mut command = MetadataCommand::new();
    command.manifest_path(workspace_root()?.join("Cargo.toml"));
    if !resolved {
        command.no_deps();
    }
    Ok(command.exec()?)
}

fn pick(tc: &TestCase, len: usize) -> usize {
    tc.draw(gs::integers::<usize>().max_value(len.saturating_sub(1)))
}

fn flip(tc: &TestCase) -> bool {
    tc.draw(gs::booleans())
}

fn word(tc: &TestCase, alphabet: &str) -> String {
    tc.draw(gs::text().alphabet(alphabet).min_size(1).max_size(2))
}

fn write(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, contents)
}

fn is_zen(name: &str) -> bool {
    name.starts_with("zen-") || name.starts_with("zen_")
}

fn sorted(mut rules: Vec<&'static str>) -> Vec<&'static str> {
    rules.sort_unstable();
    rules
}

fn fired<const N: usize>(rows: [(&'static str, bool); N]) -> Vec<&'static str> {
    rows.into_iter()
        .filter(|(_, hit)| *hit)
        .map(|(rule, _)| rule)
        .collect()
}

fn find<'a>(list: &'a mut Value, key: &str, name: &str) -> Option<&'a mut Value> {
    list.get_mut(key)?
        .as_array_mut()?
        .iter_mut()
        .find(|item| item.get("name").and_then(Value::as_str) == Some(name))
}

struct Graph {
    base: Value,
    base_rules: Vec<&'static str>,
    members: BTreeSet<String>,
    root: PathBuf,
    pin: ZenPin,
    natives: Vec<String>,
    pool: Vec<String>,
}

fn graph() -> Result<Graph, Box<dyn std::error::Error>> {
    let md = metadata(false)?;
    let cell = md.packages.iter().find(|p| p.name.as_str() == "norn-cell");
    let native = cell
        .and_then(|p| p.features.get("native"))
        .ok_or("native")?;
    let natives = native.iter().filter_map(|f| f.strip_prefix("dep:"));
    let members: BTreeSet<String> = md
        .workspace_packages()
        .into_iter()
        .map(|p| p.name.to_string())
        .collect();
    let pin = ZenPin::checked_in()?;
    let extra = [GUARD_CRATE, "jiff", "jiff-tzdb", "zen-schema-resolvers"];
    let owners = SINGLE_OWNER.iter().map(|(krate, _)| krate);
    let fixed = RING0_FORBIDDEN_PREFIXES
        .iter()
        .chain(RING0_FORBIDDEN_EVALUATORS);
    let named = fixed.chain(RETIRED_ZEN_CRATES).chain(owners).chain(&extra);
    let mut pool: BTreeSet<String> = named.map(|name| (*name).to_owned()).collect();
    pool.extend(crates().iter().flat_map(|rule| rule.third_party.clone()));
    pool.extend(pin.forbidden.iter().chain(&pin.forbidden_wasm32).cloned());
    pool.extend(members.iter().cloned());
    Ok(Graph {
        base: serde_json::to_value(&md)?,
        base_rules: rules_of(&check_dependencies(&md)),
        members,
        root: md.workspace_root.as_std_path().to_path_buf(),
        pin,
        natives: natives.map(str::to_owned).collect(),
        pool: pool.into_iter().collect(),
    })
}

struct Edge {
    from: String,
    to: String,
    kind: usize,
    source: usize,
    path: usize,
    defaults: bool,
    features: Vec<String>,
}

fn draw_edge(tc: &TestCase, g: &Graph) -> Option<Edge> {
    let members: Vec<&String> = g.members.iter().collect();
    let suffix = tc.draw(gs::text().alphabet("-_x").max_size(2));
    let feature = gs::text().alphabet("abjs").min_size(1).max_size(3);
    Some(Edge {
        from: (*members.get(pick(tc, members.len()))?).clone(),
        to: format!("{}{suffix}", g.pool.get(pick(tc, g.pool.len()))?),
        kind: pick(tc, 3),
        source: pick(tc, 3),
        path: pick(tc, 3),
        defaults: flip(tc),
        features: tc.draw(gs::vecs(feature).max_size(2)),
    })
}

fn inject(g: &Graph, e: &Edge) -> Option<Metadata> {
    let zen = is_zen(&e.to);
    let source = match (zen, e.source) {
        (true, 0) => Value::Null,
        (true, 1) => json!(CRATES_IO),
        (true, _) => json!(FORK_SOURCE),
        (false, _) if g.members.contains(&e.to) => Value::Null,
        (false, _) => json!(CRATES_IO),
    };
    let vendored = g.pin.crate_dir(&g.root, &e.to);
    let elsewhere = g.root.join(&g.pin.vendor_path).join(format!("x{}", e.to));
    let path = match (zen, e.path) {
        (true, 0) => vendored.map_or(Value::Null, |dir| json!(dir)),
        (true, 1) => json!(elsewhere),
        _ => Value::Null,
    };
    let kind = [Value::Null, json!("dev"), json!("build")]
        .into_iter()
        .nth(e.kind);
    let features = if zen { e.features.clone() } else { Vec::new() };
    let mut value = g.base.clone();
    find(&mut value, "packages", &e.from)?
        .get_mut("dependencies")?
        .as_array_mut()?
        .push(json!({
            "name": e.to, "source": source, "req": "*", "kind": kind, "rename": null,
            "optional": false, "uses_default_features": !zen || e.defaults,
            "features": features, "target": null, "registry": null, "path": path
        }));
    serde_json::from_value(value).ok()
}

fn declared(
    e: &Edge,
    members: &BTreeSet<String>,
    inherit: bool,
) -> Result<Vec<&'static str>, Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let (from, to) = (&e.from, &e.to);
    let with_target = members.contains(to) && to != from;
    let dirs = if with_target {
        r#"["m0", "m1"]"#
    } else {
        r#"["m0"]"#
    };
    let alias = format!("probe-alias = {{ package = {to:?}, version = \"1\" }}");
    let root = format!("[workspace]\nmembers = {dirs}\n[workspace.dependencies]\n{alias}\n");
    write(&dir.path().join("Cargo.toml"), root.as_bytes())?;
    let section = ["dependencies", "dev-dependencies", "build-dependencies"]
        .get(e.kind)
        .copied()
        .unwrap_or("dependencies");
    let entry = if inherit {
        "probe-alias = { workspace = true }".to_owned()
    } else {
        format!("{to:?} = \"1\"")
    };
    let manifest =
        format!("[package]\nname = {from:?}\nversion = \"0.1.0\"\n[{section}]\n{entry}\n");
    write(&dir.path().join("m0/Cargo.toml"), manifest.as_bytes())?;
    if with_target {
        let target = format!("[package]\nname = {to:?}\nversion = \"0.1.0\"\n");
        write(&dir.path().join("m1/Cargo.toml"), target.as_bytes())?;
    }
    Ok(sorted(rules_of(&check_declared_dependencies(dir.path())?)))
}

fn model_norn_edge(from: &CrateRule, to: &str, dev: bool) -> Vec<&'static str> {
    let listed = |names: &[String]| names.iter().any(|name| name == to);
    let support = crate_rule(to).is_some_and(|rule| rule.ring == Ring::TestSupport);
    let known = KNOWN_EDGE_VIOLATIONS
        .iter()
        .any(|(a, b, _)| *a == from.name && *b == to);
    let open = !support && !listed(&from.allowed_norn);
    let dev_only = listed(&from.dev_only_norn);
    fired([
        ("test-support-dev-only", support && !dev),
        ("norn-dev-only-edge", open && dev_only && !dev),
        ("norn-edge", open && !dev_only && !known),
    ])
}

fn model_zen(g: &Graph, e: &Edge) -> Vec<&'static str> {
    let vendored = e.source == 0 && e.path == 0 && g.pin.crates.contains_key(&e.to);
    let profile = g.pin.profile.get(&e.to);
    let extra = |set: &BTreeSet<String>| e.features.iter().any(|f| !set.contains(f));
    fired([
        ("zen-source", !vendored),
        ("zen-profile", profile.is_none()),
        ("zen-profile", profile.is_some() && e.defaults),
        ("zen-profile", profile.is_some_and(extra)),
    ])
}

fn model_third_party(g: &Graph, from: &CrateRule, e: &Edge, meta: bool) -> Vec<&'static str> {
    let (to, dev, ring) = (e.to.as_str(), e.kind == 1, from.ring);
    let owned = SINGLE_OWNER
        .iter()
        .any(|(k, o)| *k == to && *o != from.name);
    let intra = ring == Ring::Vendored && is_zen(to);
    let listed = from.third_party.iter().any(|name| name == to);
    let known = KNOWN_THIRD_PARTY_VIOLATIONS
        .iter()
        .any(|(a, b, _)| *a == from.name && *b == to);
    let bare = |rest: &str| rest.is_empty() || rest.starts_with(['-', '_']);
    let host = RING0_FORBIDDEN_PREFIXES
        .iter()
        .any(|p| to.strip_prefix(*p).is_some_and(bare));
    let evaluator = RING0_FORBIDDEN_EVALUATORS.contains(&to);
    let mut bans = g.pin.forbidden.iter().chain(&g.pin.forbidden_wasm32);
    let banned = meta && bans.any(|name| name == to);
    let zero = ring == Ring::Zero;
    fired([
        ("single-owner", owned && !intra),
        (
            "vendored-forbidden",
            ring == Ring::Vendored && !dev && (banned || evaluator),
        ),
        (
            "test-support-unlisted",
            ring == Ring::TestSupport && !dev && !listed,
        ),
        ("ring0-host", zero && host),
        ("ring0-evaluator", zero && evaluator),
        ("ring0-unlisted", zero && !dev && !listed && !known),
    ])
}

fn model_dependency(g: &Graph, e: &Edge, meta: bool) -> Option<Vec<&'static str>> {
    let from = crate_rule(&e.from)?;
    let (to, dev, zen) = (e.to.as_str(), e.kind == 1, is_zen(&e.to));
    if to == GUARD_CRATE || (zen && !meta) {
        return Some(fired([("guard-dependency", to == GUARD_CRATE)]));
    }
    let expr = e.from == "norn-expr";
    let jiff = meta && !dev && expr && to == "jiff";
    let tzdb = meta && !dev && (expr || e.from == "zen-expression") && to == "jiff-tzdb";
    let native = meta && e.kind == 0 && e.from == "norn-cell" && g.natives.iter().any(|n| n == to);
    let mut out = fired([
        ("norn-expr-temporal-features", jiff),
        ("norn-expr-timezone-features", jiff || tzdb),
        ("norn-cell-native-feature", native),
    ]);
    let (edge, norn) = (to != e.from, g.members.contains(to) && !zen);
    if edge && norn {
        out.extend(model_norn_edge(from, to, dev));
    }
    if edge && zen {
        out.extend(model_zen(g, e));
    }
    if edge && !norn {
        out.extend(model_third_party(g, from, e, meta));
    }
    Some(sorted(out))
}

#[test]
fn dependency_rules_match_model() {
    let g = graph().unwrap();
    Hegel::new(|tc| {
        let e = draw_edge(&tc, &g).unwrap();
        let inherit = tc.draw(gs::booleans());
        let violations = check_dependencies(&inject(&g, &e).unwrap());
        let mut expected = model_dependency(&g, &e, true).unwrap();
        expected.extend(&g.base_rules);
        assert_eq!(
            rules_of(&violations),
            sorted(expected),
            "{}",
            render(&violations)
        );
        let manifest_model = model_dependency(&g, &e, false).unwrap();
        assert_eq!(declared(&e, &g.members, inherit).unwrap(), manifest_model);
    })
    .settings(settings(40))
    .run();
}

#[test]
fn raw_json_byte_calls_match_model() {
    Hegel::new(|tc| {
        let names =
            tc.draw(gs::vecs(gs::text().alphabet("abc").min_size(1).max_size(3)).max_size(3));
        let aliases: Vec<String> = names.iter().map(|alias| format!("j{alias}")).collect();
        let forms = [
            "use serde_json as A;",
            "use serde_json::{self as A};",
            "extern crate serde_json as A;",
        ];
        let mut lines: Vec<String> = aliases
            .iter()
            .map(|a| forms[pick(&tc, 3)].replace('A', a))
            .collect();
        let mut known: BTreeSet<&str> = aliases.iter().map(String::as_str).collect();
        known.insert("serde_json");
        let prefixes: Vec<&str> = known.iter().copied().chain(["xq"]).collect();
        let mut functions = RAW_JSON_BYTE_FNS.to_vec();
        functions.extend(["to_string", "from_slice"]);
        let mut expected = Vec::new();
        for i in 0..pick(&tc, 6) {
            let prefix = prefixes[pick(&tc, prefixes.len())];
            let function = functions[pick(&tc, functions.len())];
            let kind = pick(&tc, 4);
            let call = format!("{prefix}::{function}(&1)");
            lines.push(match kind {
                0 => format!("fn f{i}() {{ let v = {call}; }}"),
                1 => format!("fn f{i}() {{ hash(&format!(\"{{:?}}\", {call})); }}"),
                2 => format!("use {prefix}::{function};"),
                _ => format!("use {prefix}::*;"),
            });
            let name = if kind == 3 { "*" } else { function };
            let raw = kind == 3 || RAW_JSON_BYTE_FNS.contains(&function);
            expected.extend((known.contains(prefix) && raw).then(|| format!("serde_json::{name}")));
        }
        let source = lines.join("\n");
        assert_eq!(raw_json_byte_calls(&source).unwrap(), expected);
    })
    .settings(settings(48))
    .run();
}

fn pairs(tc: &TestCase) -> Vec<(String, String)> {
    (0..pick(tc, 3))
        .map(|_| (word(tc, "ab"), word(tc, "ab")))
        .collect()
}

fn joined(list: &[(String, String)]) -> BTreeSet<String> {
    list.iter().map(|(a, b)| format!("{a} -> {b}")).collect()
}

fn validators(tc: &TestCase) -> Vec<String> {
    (0..pick(tc, 3))
        .map(|_| format!("f0.rs::validate_{}", word(tc, "ab")))
        .collect()
}

fn found_validators(tc: &TestCase, dir: &Path) -> std::io::Result<BTreeSet<String>> {
    let mut found = BTreeSet::new();
    for file in 0..pick(tc, 3) {
        let mut items = Vec::new();
        for _ in 0..pick(tc, 4) {
            let prefix = if flip(tc) { "validate_" } else { "" };
            let name = format!("{prefix}{}", word(tc, "ab"));
            let vis = ["", "pub ", "pub(crate) "]
                .get(pick(tc, 3))
                .copied()
                .unwrap_or("");
            let item = format!("{vis}fn {name}() {{}}");
            let wrapped = format!("impl S {{ {item} }}");
            items.push(if flip(tc) { wrapped } else { item });
            if !vis.is_empty() && !prefix.is_empty() {
                found.insert(format!("f{file}.rs::{name}"));
            }
        }
        write(
            &dir.join(format!("f{file}.rs")),
            items.join("\n").as_bytes(),
        )?;
    }
    Ok(found)
}

fn triples(list: &[(String, String)]) -> Vec<(&str, &str, &str)> {
    list.iter()
        .map(|(a, b)| (a.as_str(), b.as_str(), "probe"))
        .collect()
}

fn labelled<'a>(
    rule: &'static str,
    items: impl Iterator<Item = &'a String>,
) -> Vec<(&'static str, String)> {
    items.map(|item| (rule, item.clone())).collect()
}

fn shrink_model(lists: [(BTreeSet<String>, BTreeSet<String>); 3]) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    for (allow, base) in lists {
        out.extend(labelled("allowlist-grew", allow.difference(&base)));
        out.extend(labelled("stale-baseline", base.difference(&allow)));
    }
    out
}

#[test]
fn allowlists_match_model() {
    Hegel::new(|tc| {
        let dir = tempfile::tempdir().unwrap();
        let found = found_validators(&tc, dir.path()).unwrap();
        assert_eq!(pub_validate_fns(dir.path()).unwrap(), found);
        let allow = validators(&tc);
        let allow_refs: Vec<&str> = allow.iter().map(String::as_str).collect();
        let allowed: BTreeSet<String> = allow.iter().cloned().collect();
        let mut expected = labelled("norn-ir-validate", found.difference(&allowed));
        expected.extend(labelled("stale-allowlist", allowed.difference(&found)));
        let base = (pairs(&tc), pairs(&tc), validators(&tc));
        let (allow_edges, allow_third) = (pairs(&tc), pairs(&tc));
        let edges: Vec<[&String; 2]> = base.0.iter().map(|(a, b)| [a, b]).collect();
        let doc = json!({ "norn_edges": edges, "third_party": joined(&base.1), "norn_ir_validators": base.2 });
        let (edge_refs, third_refs) = (triples(&allow_edges), triples(&allow_third));
        let shrink = check_baseline_against(&doc.to_string(), &edge_refs, &third_refs, &allow_refs);
        let base_validators = base.2.into_iter().collect();
        expected.extend(shrink_model([
            (joined(&allow_edges), joined(&base.0)),
            (joined(&allow_third), joined(&base.1)),
            (allowed, base_validators),
        ]));
        let mut violations = check_validators_against(&found, &allow_refs);
        violations.extend(shrink.unwrap());
        let rules: Vec<&str> = expected.iter().map(|(rule, _)| *rule).collect();
        assert_eq!(rules_of(&violations), rules);
        assert!(
            violations
                .iter()
                .zip(&expected)
                .all(|(v, (_, item))| v.message.contains(item.as_str()))
        );
    })
    .settings(settings(32))
    .run();
}

fn add_zen_copies(
    tc: &TestCase,
    md: &mut Value,
    root: &Path,
    pin: &ZenPin,
) -> Option<Vec<&'static str>> {
    let template = find(md, "packages", "zen-types")?.clone();
    let mut names: Vec<&str> = pin.crates.keys().map(String::as_str).collect();
    names.extend(RETIRED_ZEN_CRATES);
    let mut expected = Vec::new();
    for i in 0..pick(tc, 4) {
        let name = *names.get(pick(tc, names.len()))?;
        let mode = pick(tc, 3);
        let vendored = pin.crate_dir(root, name).filter(|_| mode == 0);
        expected.extend(fired([
            ("zen-retired", RETIRED_ZEN_CRATES.contains(&name)),
            ("zen-package-source", vendored.is_none()),
        ]));
        let elsewhere = PathBuf::from(format!("/tmp/zen{i}"));
        let mut pkg = template.clone();
        let obj = pkg.as_object_mut()?;
        obj.insert("name".into(), json!(name));
        obj.insert(
            "id".into(),
            json!(format!("path+file:///probe/{i}#{name}@2.0.1")),
        );
        obj.insert(
            "manifest_path".into(),
            json!(vendored.unwrap_or(elsewhere).join("Cargo.toml")),
        );
        obj.insert("source".into(), json!((mode == 2).then_some(FORK_SOURCE)));
        md.get_mut("packages")?.as_array_mut()?.push(pkg);
    }
    Some(sorted(expected))
}

#[test]
fn resolved_graph_rules_match_model() {
    let (resolved, pin) = (metadata(true).unwrap(), ZenPin::checked_in().unwrap());
    let root = resolved.workspace_root.as_std_path().to_path_buf();
    let base = serde_json::to_value(&resolved).unwrap();
    let base_io = check_ring0_io_free(&resolved);
    let zero = |name: &String| crate_rule(name).is_some_and(|rule| rule.ring == Ring::Zero);
    let ring0: Vec<String> = resolved
        .workspace_packages()
        .into_iter()
        .map(|p| p.name.to_string())
        .filter(zero)
        .collect();
    let present = |name: &&str| resolved.packages.iter().any(|p| p.name.as_str() == *name);
    let io: Vec<&str> = RING0_IO_CRATES.iter().copied().filter(present).collect();
    Hegel::new(|tc| {
        let mut value = base.clone();
        let expected = add_zen_copies(&tc, &mut value, &root, &pin).unwrap();
        let (from, to) = (&ring0[pick(&tc, ring0.len())], io[pick(&tc, io.len())]);
        let (edge, unresolved) = (flip(&tc), flip(&tc));
        let to_id = find(&mut value, "packages", to).unwrap()["id"].clone();
        let from_id = find(&mut value, "packages", from).unwrap()["id"].clone();
        let nodes = value["resolve"]["nodes"].as_array_mut().unwrap();
        let node = nodes.iter_mut().find(|n| n["id"] == from_id).unwrap();
        let dep =
            json!({ "name": to, "pkg": to_id, "dep_kinds": [{ "kind": null, "target": null }] });
        node["deps"]
            .as_array_mut()
            .unwrap()
            .extend(edge.then_some(dep));
        if unresolved {
            value["resolve"] = Value::Null;
        }
        let md: Metadata = serde_json::from_value(value).unwrap();
        assert_eq!(rules_of(&check_zen_packages(&md, &pin)), expected);
        let found = check_ring0_io_free(&md);
        let (root_tag, io_tag) = (format!("`{from}`"), format!("`{to}`"));
        let reached = |v: &Violation| v.message.contains(&root_tag) && v.message.contains(&io_tag);
        match (unresolved, edge) {
            (true, _) => assert_eq!(rules_of(&found), ["ring0-io-unresolved"]),
            (false, false) => assert_eq!(found, base_io),
            (false, true) => assert!(found.iter().any(reached), "{}", render(&found)),
        }
    })
    .settings(settings(24))
    .run();
}
