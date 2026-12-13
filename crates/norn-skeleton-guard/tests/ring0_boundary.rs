mod common;

use common::{render, rules_of};

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use cargo_metadata::{Dependency, Metadata, MetadataCommand, Package};
use hegel::generators as gs;
use hegel::{Database, HealthCheck, Hegel, Settings, TestCase};
use norn_skeleton_guard::Violation;
use norn_skeleton_guard::ring0_boundary::{
    NORN_IR_SCHEMA_WIDGET_MODULES, RING0_CORE_CRATES, RING0_FORBIDDEN_DIRECT_UI_CRATES,
    RING0_FORBIDDEN_HOST_ADAPTERS, RING0_FORBIDDEN_OLAP_LAKE, RING0_FORBIDDEN_UI_FRAMEWORKS,
    RING1_UI_INTERNAL_FEATURE, check_ring0_dependencies, check_ring0_ui_modules,
    check_ring1_ui_feature_seam, is_ui_widget_segment, ring0_ui_modules,
};
use serde_json::{Value, json};

fn settings(cases: u64) -> Settings {
    Settings::new()
        .test_cases(cases)
        .database(Database::Disabled)
        .suppress_health_check([HealthCheck::TooSlow])
}

fn resolved_metadata() -> Result<Metadata, Box<dyn std::error::Error>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    Ok(MetadataCommand::new()
        .manifest_path(root.join("Cargo.toml"))
        .exec()?)
}

fn package_mut<'a>(metadata: &'a mut Metadata, name: &str) -> Option<&'a mut Package> {
    metadata
        .packages
        .iter_mut()
        .find(|pkg| pkg.name.as_str() == name)
}

fn dependency(to: &str, rename: Option<&str>, features: &[&str]) -> serde_json::Result<Dependency> {
    serde_json::from_value(json!({
        "name": to, "source": null, "req": "*", "kind": null, "rename": rename,
        "optional": rename.is_some(), "uses_default_features": true, "features": features,
        "target": null, "registry": null, "path": null
    }))
}

fn write_file(root: &Path, rel: &str, text: &str) -> std::io::Result<()> {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, text)
}

fn pick<'a, T>(tc: &TestCase, items: &'a [T]) -> Option<&'a T> {
    items.get(tc.draw(gs::integers::<usize>().max_value(items.len().saturating_sub(1))))
}

fn word(tc: &TestCase) -> String {
    tc.draw(gs::text().alphabet("qz").min_size(1).max_size(3))
}

fn model_rule(dep: &str, direct: bool) -> Option<&'static str> {
    let direct_ui: &[&str] = if direct {
        RING0_FORBIDDEN_DIRECT_UI_CRATES
    } else {
        &[]
    };
    [
        (RING0_FORBIDDEN_HOST_ADAPTERS, "ring0-host-adapter"),
        (RING0_FORBIDDEN_OLAP_LAKE, "ring0-olap-lake"),
        (RING0_FORBIDDEN_UI_FRAMEWORKS, "ring0-ui-crate"),
        (direct_ui, "ring0-ui-crate"),
    ]
    .into_iter()
    .find(|(prefixes, _)| {
        prefixes.iter().any(|prefix| {
            dep == *prefix
                || (*prefix != "smol"
                    && dep
                        .strip_prefix(prefix)
                        .is_some_and(|rest| rest.starts_with(['-', '_'])))
        })
    })
    .map(|(_, rule)| rule)
}

fn fresh(before: &[Violation], after: Vec<Violation>) -> Vec<Violation> {
    after.into_iter().filter(|v| !before.contains(v)).collect()
}

fn edit_direct(tc: &TestCase, meta: &mut Metadata) -> Option<(&'static str, String, usize)> {
    let tables = [
        RING0_FORBIDDEN_HOST_ADAPTERS,
        RING0_FORBIDDEN_OLAP_LAKE,
        RING0_FORBIDDEN_UI_FRAMEWORKS,
        RING0_FORBIDDEN_DIRECT_UI_CRATES,
    ];
    let core = *pick(tc, RING0_CORE_CRATES)?;
    let stem = if tc.draw(gs::booleans()) {
        word(tc)
    } else {
        (*pick(tc, pick(tc, &tables)?)?).to_owned()
    };
    let dep = match tc.draw(gs::integers::<u8>().max_value(3)) {
        0 => stem,
        1 => format!("{stem}-{}", word(tc)),
        2 => format!("{stem}_{}", word(tc)),
        _ => format!("{stem}{}", word(tc)),
    };
    let rename = tc.draw(gs::booleans()).then(|| format!("r{}", word(tc)));
    let alias = rename.clone().unwrap_or_else(|| dep.clone());
    let forms = tc.draw(gs::btree_sets(gs::integers::<u8>().max_value(3)).max_size(4));
    let forwards: Vec<String> = forms
        .iter()
        .map(|form| match form {
            0 => format!("{alias}/extra"),
            1 => format!("{alias}?/extra"),
            2 => format!("dep:{alias}"),
            _ => "std".to_owned(),
        })
        .collect();
    let pkg = package_mut(meta, core)?;
    pkg.dependencies
        .push(dependency(&dep, rename.as_deref(), &[]).ok()?);
    pkg.features.insert("zz-fwd".into(), forwards);
    Some((core, dep, forms.iter().filter(|f| **f != 3).count()))
}

fn edit_resolve(
    tc: &TestCase,
    meta: &mut Metadata,
    pool: &[&Package],
) -> Option<(&'static str, Option<String>)> {
    let root = *pick(tc, RING0_CORE_CRATES)?;
    let target = *pick(tc, pool)?;
    let kind = tc.draw(gs::integers::<usize>().max_value(2));
    let root_id = package_mut(meta, root)?.id.clone();
    let edge_kind = match kind {
        0 => Value::Null,
        1 => json!("build"),
        _ => json!("dev"),
    };
    let edge = json!({
        "name": target.name.as_str(),
        "pkg": target.id,
        "dep_kinds": [{ "kind": edge_kind, "target": null }]
    });
    meta.resolve
        .as_mut()?
        .nodes
        .iter_mut()
        .find(|node| node.id == root_id)?
        .deps
        .push(serde_json::from_value(edge).ok()?);
    let rule = model_rule(target.name.as_str(), false).filter(|_| kind != 2);
    Some((root, rule.map(|r| format!("{r}-transitive"))))
}

fn edit_seam(tc: &TestCase, meta: &mut Metadata, members: &[String]) -> Option<(String, usize)> {
    let name = pick(tc, members)?.clone();
    let rename = tc.draw(gs::booleans()).then(|| format!("n{}", word(tc)));
    let alias = rename.clone().unwrap_or_else(|| "norn-checker".to_owned());
    let (with_dep, enables, declare) = (
        tc.draw(gs::booleans()),
        tc.draw(gs::booleans()),
        tc.draw(gs::booleans()),
    );
    let entries: BTreeSet<String> = tc
        .draw(gs::btree_sets(gs::integers::<u8>().max_value(4)).max_size(5))
        .into_iter()
        .map(|form| match form {
            0 => format!("{alias}/{RING1_UI_INTERNAL_FEATURE}"),
            1 => format!("{alias}?/{RING1_UI_INTERNAL_FEATURE}"),
            2 => format!("norn-checker/{RING1_UI_INTERNAL_FEATURE}"),
            3 => RING1_UI_INTERNAL_FEATURE.to_owned(),
            _ => format!("{alias}/other"),
        })
        .collect();
    let leaks = entries
        .iter()
        .filter(|entry| {
            entry.as_str() == RING1_UI_INTERNAL_FEATURE
                || entry
                    .strip_suffix(&format!("/{RING1_UI_INTERNAL_FEATURE}"))
                    .is_some_and(|t| {
                        let t = t.strip_suffix('?').unwrap_or(t);
                        t == "norn-checker" || (with_dep && t == alias)
                    })
        })
        .count()
        .saturating_add(usize::from(declare))
        .saturating_add(usize::from(with_dep && enables));
    let pkg = package_mut(meta, &name)?;
    let features: &[&str] = if enables {
        &[RING1_UI_INTERNAL_FEATURE]
    } else {
        &[]
    };
    if with_dep {
        pkg.dependencies
            .push(dependency("norn-checker", rename.as_deref(), features).ok()?);
    }
    if declare {
        pkg.features
            .insert(RING1_UI_INTERNAL_FEATURE.to_owned(), Vec::new());
    }
    pkg.features
        .insert("zz-seam".into(), entries.into_iter().collect());
    Some((name, leaks))
}

#[test]
fn metadata_edits_match_the_dependency_and_feature_models() {
    let base = resolved_metadata().unwrap();
    let deps_before = check_ring0_dependencies(&base);
    let seam_before = check_ring1_ui_feature_seam(&base);
    let pool: Vec<&Package> = base
        .packages
        .iter()
        .filter(|pkg| model_rule(pkg.name.as_str(), true).is_some())
        .collect();
    let members: Vec<String> = base
        .workspace_packages()
        .iter()
        .map(|pkg| pkg.name.as_str().to_owned())
        .collect();
    Hegel::new(|tc| {
        let mut meta = base.clone();
        let (core, dep, forwards) = edit_direct(&tc, &mut meta).unwrap();
        let (root, transitive_rule) = edit_resolve(&tc, &mut meta, &pool).unwrap();
        let (seam_pkg, leaks) = edit_seam(&tc, &mut meta, &members).unwrap();

        let (transitive, direct): (Vec<_>, Vec<_>) =
            fresh(&deps_before, check_ring0_dependencies(&meta))
                .into_iter()
                .partition(|v| v.rule.ends_with("-transitive"));
        let expected: Vec<&str> = model_rule(&dep, true)
            .into_iter()
            .flat_map(|rule| std::iter::repeat_n(rule, forwards.saturating_add(1)))
            .collect();
        assert_eq!(rules_of(&direct), expected, "{}", render(&direct));
        assert!(
            direct
                .iter()
                .all(|v| v.message.contains(&format!("`{core}`")) && v.message.contains(&dep)),
            "{}",
            render(&direct)
        );
        let reached: BTreeSet<String> = transitive.iter().map(|v| v.rule.to_owned()).collect();
        let modeled: BTreeSet<String> = transitive_rule.iter().cloned().collect();
        assert_eq!(reached, modeled, "{}", render(&transitive));
        assert_eq!(
            transitive
                .iter()
                .any(|v| v.message.contains(&format!("`{root}` transitively"))),
            transitive_rule.is_some()
        );

        let seam = fresh(&seam_before, check_ring1_ui_feature_seam(&meta));
        assert_eq!(
            rules_of(&seam),
            vec!["ring1-ui-internal-feature-leak"; leaks],
            "{}",
            render(&seam)
        );
        assert!(
            seam.iter()
                .all(|v| v.message.contains(&format!("crate `{seam_pkg}`")))
        );
    })
    .settings(settings(32))
    .run();
}

type UiSeed = (BTreeSet<String>, Vec<(bool, bool)>);

fn seed_ui_modules(root: &Path, drawn: Vec<(usize, u8, String, u8)>) -> std::io::Result<UiSeed> {
    for schema in NORN_IR_SCHEMA_WIDGET_MODULES {
        write_file(root, schema, "pub struct Schema;\n")?;
    }
    let mut libs: BTreeMap<&str, Vec<String>> = RING0_CORE_CRATES
        .iter()
        .map(|krate| (*krate, Vec::new()))
        .collect();
    libs.insert(
        "norn-ir",
        vec!["pub mod widget;".into(), "pub mod widget_ux;".into()],
    );
    let mut checks = Vec::new();
    let mut modules = BTreeMap::new();
    for (krate, shape, stem, place) in drawn {
        let segment = match shape {
            0 => stem,
            1 => "ui".to_owned(),
            2 => format!("ui_{stem}"),
            3 => format!("{stem}_ui"),
            _ => format!("{stem}widget"),
        };
        checks.push((
            is_ui_widget_segment(&segment.to_ascii_uppercase()),
            shape != 0,
        ));
        if let Some(&krate_name) = RING0_CORE_CRATES.get(krate) {
            modules.insert((krate_name, segment), (shape != 0, place));
        }
    }
    let mut found = BTreeSet::new();
    for (index, ((krate, segment), (ui, place))) in modules.iter().enumerate() {
        let src = format!("crates/{krate}/src");
        let Some(lib) = libs.get_mut(krate) else {
            continue;
        };
        match place {
            0 => write_file(root, &format!("{src}/{segment}.rs"), "pub fn f() {}\n")?,
            1 => {
                write_file(root, &format!("{src}/{segment}.rs"), "pub fn f() {}\n")?;
                lib.push(format!("pub mod {segment};"));
            }
            2 => lib.push(format!("pub mod {segment} {{ pub fn g() {{}} }}")),
            _ => {
                write_file(root, &format!("{src}/p{index}.rs"), "pub fn f() {}\n")?;
                lib.push(format!("#[path = \"p{index}.rs\"]\npub mod {segment};"));
            }
        }
        if *ui {
            found.insert(if *place < 2 {
                format!("{src}/{segment}.rs")
            } else {
                format!("{src}/lib.rs::mod {segment}")
            });
        }
    }
    for (krate, lines) in &libs {
        write_file(
            root,
            &format!("crates/{krate}/src/lib.rs"),
            &lines.join("\n"),
        )?;
    }
    Ok((found, checks))
}

#[test]
fn ring0_ui_module_scan_and_shrink_only_baseline_match_the_model() {
    Hegel::new(|tc| {
        let dir = tempfile::tempdir().unwrap();
        let drawn = tc.draw(
            gs::vecs(hegel::tuples!(
                gs::integers::<usize>().max_value(RING0_CORE_CRATES.len().saturating_sub(1)),
                gs::integers::<u8>().max_value(4),
                gs::text().alphabet("abc").min_size(1).max_size(3),
                gs::integers::<u8>().max_value(3)
            ))
            .max_size(5),
        );
        let (found, checks) = seed_ui_modules(dir.path(), drawn).unwrap();
        assert!(checks.iter().all(|(a, b)| a == b));
        let scanned = ring0_ui_modules(dir.path()).unwrap();
        assert_eq!(scanned, found);

        let keep = tc.draw(
            gs::vecs(gs::booleans())
                .min_size(found.len())
                .max_size(found.len()),
        );
        let stale: BTreeSet<String> = tc
            .draw(gs::btree_sets(gs::text().alphabet("xy").min_size(1).max_size(2)).max_size(2))
            .into_iter()
            .map(|name| format!("gone/{name}.rs"))
            .collect();
        let baseline: BTreeSet<&String> = found
            .iter()
            .zip(&keep)
            .filter(|(_, kept)| **kept)
            .map(|(item, _)| item)
            .chain(&stale)
            .collect();
        let mut expected: BTreeSet<(&str, &str)> = found
            .iter()
            .filter(|item| !baseline.contains(item))
            .map(|item| ("ring0-ui-module", item.as_str()))
            .collect();
        expected.extend(
            stale
                .iter()
                .map(|item| ("stale-ring0-ui-baseline", item.as_str())),
        );
        let baseline = json!({ "ring0_ui_modules": baseline }).to_string();
        let v = check_ring0_ui_modules(&scanned, &baseline).unwrap();
        let actual: BTreeSet<(&str, &str)> = v
            .iter()
            .map(|violation| {
                let item = violation.message.split('`').nth(1).unwrap();
                (violation.rule, item)
            })
            .collect();
        assert_eq!(actual, expected, "{}", render(&v));
    })
    .settings(settings(24))
    .run();
}
