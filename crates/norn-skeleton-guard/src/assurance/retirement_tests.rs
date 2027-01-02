use std::collections::BTreeMap;
use std::path::Path;

use super::contracts::Contracts;
use super::surfaces::{self, Inventory};
use super::tests::{OPENAPI, SPEC};
use crate::Violation;
use crate::baseline_shrink::git;
use crate::cli_compat;
use crate::retirements::{Retirement, Retirements};
use crate::route_authz::Dispatch;

const MANIFEST: &str = include_str!("../../verus-manifest.json");
const GONE: &str = "crates/removed-by-the-test";

fn cli_contract() -> Result<String, String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../norn-cli/cli.contract.json");
    std::fs::read_to_string(path).map_err(|error| error.to_string())
}

fn record<'a>(entries: impl IntoIterator<Item = &'a String>) -> Retirement {
    Retirement {
        approval: "#1".to_owned(),
        reason: "Not used".to_owned(),
        paths: [GONE.to_owned()].into(),
        entries: entries.into_iter().cloned().collect(),
        ..Retirement::default()
    }
}

fn retired(record: Retirement) -> Retirements {
    Retirements(BTreeMap::from([("test".to_owned(), record)]))
}

fn spec() -> Result<Contracts, String> {
    let mut contracts = Contracts::parse(SPEC)?;
    contracts.retired = Retirements::default();
    Ok(contracts)
}

fn regressions(old: &Contracts, new: &Contracts) -> usize {
    let mut out = Vec::new();
    new.regressions(old, &mut out);
    out.len()
}

fn history(old: &Contracts, new: &Contracts) -> Result<Vec<Violation>, String> {
    let mut out = Vec::new();
    new.retired.compare(
        &old.retired,
        &old.surface(),
        &new.surface(),
        |path| Ok(path == GONE),
        |_| Ok(false),
        &mut out,
    )?;
    Ok(out)
}

fn remaining(contracts: &Contracts, inventory: &Inventory) -> Result<usize, String> {
    let mut out = Vec::new();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    contracts.remaining(&root, inventory, &mut out)?;
    Ok(out.len())
}

#[test]
fn every_feature_leaves_only_with_a_complete_record() -> Result<(), String> {
    let old = spec()?;
    let mut removable = 0_usize;
    for (id, feature) in &old.features {
        let mut new = spec()?;
        new.features.remove(id).ok_or("feature")?;
        assert_eq!(regressions(&old, &new), 1, "{id}");
        let mut full = record(&feature.entries);
        full.features.insert(id.clone());
        new.retired = retired(full.clone());
        let kept = feature.entries.iter().any(|entry| {
            ["screen ", "mcp ", "checker ", "replica "]
                .iter()
                .any(|kind| entry.starts_with(kind))
        });
        assert_eq!(new.retired.validate().is_err(), kept, "{id}");
        if kept {
            continue;
        }
        removable = removable.saturating_add(1);
        assert_eq!(regressions(&old, &new), 0, "{id}");
        assert_eq!(history(&old, &new)?, Vec::new(), "{id}");
        assert_eq!(remaining(&new, &Inventory::default())?, 0, "{id}");
        for entry in &feature.entries {
            let mut partial = full.clone();
            partial.entries.remove(entry);
            new.retired = retired(partial);
            assert_eq!(regressions(&old, &new), 1, "{id} without {entry}");
        }
        let mut split = full.clone();
        split.entries.clear();
        new.retired = Retirements(BTreeMap::from([
            ("feature".to_owned(), split),
            ("entries".to_owned(), record(&feature.entries)),
        ]));
        assert_eq!(regressions(&old, &new), 1, "{id} in two records");
        full.features.clear();
        new.retired = retired(full);
        assert_eq!(regressions(&old, &new), 1, "{id} not named");
    }
    assert!(removable > 20, "{removable}");
    Ok(())
}

#[test]
fn a_retired_entry_is_gone_from_every_feature_and_from_the_code() -> Result<(), String> {
    let old = spec()?;
    for (id, feature) in &old.features {
        for entry in &feature.entries {
            let mut new = spec()?;
            new.retired = retired(record([entry]));
            if new.retired.validate().is_err() {
                continue;
            }
            assert_eq!(remaining(&new, &Inventory::default())?, 1, "{entry} kept");
            let changed = new.features.get_mut(id).ok_or("feature")?;
            changed.entries.remove(entry);
            assert_eq!(regressions(&old, &new), 0, "{entry}");
            assert_eq!(remaining(&new, &Inventory::default())?, 0, "{entry}");
            let mut inventory = Inventory::default();
            inventory.entries.insert(entry.clone(), "code".to_owned());
            assert_eq!(remaining(&new, &inventory)?, 1, "{entry} in the code");
            if let Some((method, rest)) = entry.split_once(" /") {
                let path = format!("/{}", rest.split(' ').next().ok_or("path")?);
                let mut inventory = Inventory::default();
                inventory
                    .client
                    .insert(format!("{method} {path}"), "operation".to_owned());
                assert_eq!(remaining(&new, &inventory)?, 1, "{entry} in the client");
                for (method, path) in [
                    (Some(method.to_owned()), path.clone()),
                    (None, path.replace(['{', '}'], "")),
                ] {
                    let site = Dispatch {
                        line: 1,
                        method,
                        path: path.clone(),
                    };
                    let mut inventory = Inventory {
                        dispatches: vec![site],
                        ..Inventory::default()
                    };
                    assert_eq!(remaining(&new, &inventory)?, 1, "{entry} answered");
                    let sibling = format!("HEAD {path} CellAuthz Reads");
                    let shared = inventory
                        .dispatches
                        .iter()
                        .any(|site| site.method.is_none());
                    inventory.entries.insert(sibling, "code".to_owned());
                    let expected = usize::from(!shared);
                    assert_eq!(remaining(&new, &inventory)?, expected, "{entry} shared");
                }
            }
            let target = new
                .features
                .iter_mut()
                .find(|(other, _)| *other != id)
                .ok_or("second feature")?;
            let moved = entry
                .replace("CellAuthz", "PublicHealth")
                .replace("{id}", "{renamed}");
            target.1.entries.insert(moved);
            assert_eq!(remaining(&new, &Inventory::default())?, 1, "{entry} moved");
        }
    }
    Ok(())
}

#[test]
fn every_proof_module_leaves_only_with_its_record() -> Result<(), String> {
    let old = spec()?;
    for (id, layer) in &old.layers {
        for unit in &layer.units {
            let mut new = spec()?;
            let changed = new.layers.get_mut(id).ok_or("layer")?;
            changed.units.remove(unit);
            changed
                .callers
                .retain(|binding, _| binding.split_once('#').is_none_or(|(name, _)| name != unit));
            assert_eq!(regressions(&old, &new), 1, "{unit}");
            let mut deletion = record([]);
            deletion.units.insert(unit.clone());
            new.retired = retired(deletion.clone());
            assert!(new.retired.validate().is_err(), "{unit} not deleted");
            deletion.paths.insert(unit.clone());
            new.retired = retired(deletion);
            if new.retired.validate().is_err() {
                assert!(unit.starts_with("spock:"), "{unit}");
                continue;
            }
            assert_eq!(regressions(&old, &new), 0, "{unit}");
            assert_eq!(remaining(&new, &Inventory::default())?, 1, "{unit} on disk");
            for (surface, expected) in [(old.surface(), 0), (new.surface(), 1)] {
                let mut out = Vec::new();
                new.retired.compare(
                    &Retirements::default(),
                    &surface,
                    &new.surface(),
                    |_| Ok(true),
                    |_| Ok(false),
                    &mut out,
                )?;
                assert_eq!(out.len(), expected, "{unit} in the base");
            }
            let mut out = Vec::new();
            new.retired
                .remaining(&old.surface(), |_| Ok(false), &mut out)?;
            assert_eq!(out.len(), 1, "{unit} still registered");
        }
    }
    Ok(())
}

#[test]
fn a_caller_leaves_a_kept_proof_only_with_its_deleted_file() -> Result<(), String> {
    let old = spec()?;
    let mut unnamed = 0_usize;
    for (id, layer) in &old.layers {
        for (binding, sites) in layer.callers.iter().filter(|(_, sites)| sites.len() > 1) {
            for site in sites {
                let (file, _) = site.split_once("::").ok_or("caller")?;
                let mut new = spec()?;
                let changed = new.layers.get_mut(id).ok_or("layer")?;
                let kept = changed.callers.get_mut(binding).ok_or("binding")?;
                kept.remove(site);
                changed.sources.remove(file);
                assert_eq!(regressions(&old, &new), 1, "{site}");
                let mut deletion = record([]);
                deletion.paths.insert(file.to_owned());
                new.retired = retired(deletion);
                assert_eq!(regressions(&old, &new), 0, "{site}");
                let changed = new.layers.get_mut(id).ok_or("layer")?;
                changed.sources.insert(file.to_owned());
                assert_eq!(regressions(&old, &new), 1, "{site} still a source");
                changed_binding_is_refused(&old, new, id, binding)?;
                let folder = |site: &String| site.split_once("::").map(|(path, _)| path.to_owned());
                let Some(second) = sites.iter().find(|other| {
                    sites.len() > 2 && folder(other).is_some_and(|path| path != file)
                }) else {
                    continue;
                };
                unnamed = unnamed.saturating_add(1);
                let mut new = spec()?;
                let changed = new.layers.get_mut(id).ok_or("layer")?;
                let kept = changed.callers.get_mut(binding).ok_or("binding")?;
                kept.remove(site);
                kept.remove(second);
                changed.sources.remove(file);
                changed.sources.remove(&folder(second).ok_or("caller")?);
                let mut deletion = record([]);
                deletion.paths.insert(file.to_owned());
                new.retired = retired(deletion);
                assert_eq!(regressions(&old, &new), 1, "{second} is not named");
            }
        }
    }
    assert!(unnamed > 0);
    Ok(())
}

fn changed_binding_is_refused(
    old: &Contracts,
    mut new: Contracts,
    layer: &str,
    binding: &str,
) -> Result<(), String> {
    let changed = new.layers.get_mut(layer).ok_or("layer")?;
    changed.callers.remove(binding);
    assert_eq!(regressions(old, &new), 1, "{binding} without callers");
    Ok(())
}

#[test]
fn every_client_operation_leaves_only_with_its_route() -> Result<(), String> {
    let (old, writes) = surfaces::api(OPENAPI)?;
    let contracts = spec()?;
    let entries: Vec<_> = contracts
        .features
        .values()
        .flat_map(|feature| &feature.entries)
        .collect();
    for (route, operation) in &old {
        let mut inventory = Inventory {
            client: old.clone(),
            committing_operations: writes.clone(),
            ..Inventory::default()
        };
        inventory.client.remove(route);
        let mut new = spec()?;
        let lost = |new: &Contracts, now: &Inventory| new.lost_operations(&old, &writes, now).len();
        assert_eq!(lost(&new, &inventory), 1, "{route}");
        let sdk = format!("sdk {operation}");
        let server = entries
            .iter()
            .find(|entry| entry.starts_with(&format!("{route} ")))
            .ok_or("route has no contract")?;
        for half in [&sdk, *server] {
            new.retired = retired(record([half]));
            assert_eq!(lost(&new, &inventory), 1, "{route} with only {half}");
        }
        new.retired = Retirements(BTreeMap::from([
            ("client".to_owned(), record([&sdk])),
            ("server".to_owned(), record([*server])),
        ]));
        assert_eq!(lost(&new, &inventory), 1, "{route} in two records");
        new.retired = retired(record([&sdk, *server]));
        assert_eq!(lost(&new, &inventory), 0, "{route}");
        inventory.client.insert(route.clone(), "other".to_owned());
        assert_eq!(lost(&new, &inventory), 1, "{route} renamed");
    }
    Ok(())
}

fn command_paths(value: &serde_json::Value, prefix: &str, out: &mut Vec<String>) {
    for (name, child) in value
        .get("subcommands")
        .and_then(serde_json::Value::as_object)
        .into_iter()
        .flatten()
    {
        let path = format!("{prefix}/subcommands/{name}");
        command_paths(child, &path, out);
        out.push(path);
    }
}

#[test]
fn every_command_leaves_only_with_its_record() -> Result<(), String> {
    let text = |error: serde_json::Error| error.to_string();
    let snapshot: serde_json::Value = serde_json::from_str(&cli_contract()?).map_err(text)?;
    let old: cli_compat::Command = serde_json::from_str(&cli_contract()?).map_err(text)?;
    let mut commands = Vec::new();
    command_paths(&snapshot, "", &mut commands);
    assert!(commands.len() > 20);
    for path in &commands {
        let below: Vec<_> = commands
            .iter()
            .filter(|other| other.starts_with(&format!("{path}/")))
            .map(|other| format!("cli{}", other.replace("/subcommands/", " ")))
            .collect();
        let (parent, name) = path.rsplit_once('/').ok_or("command path")?;
        let mut changed = snapshot.clone();
        changed
            .pointer_mut(parent)
            .and_then(serde_json::Value::as_object_mut)
            .and_then(|children| children.remove(name))
            .ok_or("command")?;
        let new: cli_compat::Command = serde_json::from_value(changed).map_err(text)?;
        let entry = format!("cli{}", path.replace("/subcommands/", " "));
        for (records, expected) in [
            (Retirements::default(), 1),
            (retired(record([&format!("{entry}-other")])), 1),
            (retired(record([&entry])), usize::from(!below.is_empty())),
            (
                Retirements(BTreeMap::from([
                    ("parent".to_owned(), record([&entry])),
                    ("rest".to_owned(), record(&below)),
                ])),
                usize::from(!below.is_empty()),
            ),
            (retired(record(below.iter().chain([&entry]))), 0),
        ] {
            let mut out = Vec::new();
            new.compare(&old, "norn", &records, &mut out);
            assert_eq!(out.len(), expected, "{entry}");
        }
    }
    Ok(())
}

#[test]
fn a_record_names_what_the_base_had_and_stays_until_it_returns() -> Result<(), String> {
    let base = spec()?;
    for (id, feature) in &base.features {
        let mut full = record(&feature.entries);
        full.features.insert(id.clone());
        let mut new = spec()?;
        new.features.remove(id).ok_or("feature")?;
        new.retired = retired(full.clone());
        if new.retired.validate().is_err() {
            continue;
        }
        let items = feature.entries.len().saturating_add(1);
        let mut later = spec()?;
        later.features.remove(id).ok_or("feature")?;
        assert_eq!(history(&new, &later)?.len(), items, "{id} forgotten");
        later.retired = new.retired.clone();
        assert_eq!(history(&new, &later)?, Vec::new(), "{id} kept");
        later.retired = Retirements(BTreeMap::from([("other".to_owned(), full.clone())]));
        assert!(!history(&new, &later)?.is_empty(), "{id} renamed");
        let mut reworded = full.clone();
        reworded.approval = "#2".to_owned();
        later.retired = retired(reworded);
        assert_eq!(history(&new, &later)?.len(), 1, "{id} approval");
        let mut reworded = full.clone();
        reworded.reason = "Another reason".to_owned();
        later.retired = retired(reworded);
        assert_eq!(history(&new, &later)?.len(), 1, "{id} reason");
        let mut without = spec()?;
        without.features.remove(id).ok_or("feature")?;
        assert_eq!(
            history(&without, &new)?.len(),
            items,
            "{id} was never there"
        );
        let returned = spec()?;
        assert_eq!(history(&new, &returned)?, Vec::new(), "{id} returned");
        let mut other_path = full.clone();
        other_path.paths = ["crates/never-there".to_owned()].into();
        new.retired = retired(other_path);
        assert_eq!(history(&base, &new)?.len(), 1, "{id} path never there");
        for entry in &feature.entries {
            let mut first = full.clone();
            first.entries.remove(entry);
            let mut earlier = spec()?;
            earlier.retired = retired(first);
            later.retired = retired(full.clone());
            assert_eq!(history(&earlier, &later)?.len(), 1, "{entry} added later");
        }
    }
    Ok(())
}

#[test]
fn incomplete_records_are_refused() -> Result<(), String> {
    let good = r##"
[retired.example]
approval = "#12"
reason = "Not used"
paths = ["crates/gone"]
units = ["crates/gone/src/lib.rs"]
entries = ["cli gone", "GET /v1/gone CellAuthz Reads", "sdk gone", "actor Gone.create"]
"##;
    Contracts::parse(&format!("{SPEC}{good}"))?;
    for (from, to) in [
        ("#12", ""),
        ("#12", "12"),
        ("#12", "#0"),
        ("#12", "#012"),
        ("#12", "#1a"),
        ("#12", "approved"),
        ("Not used", " "),
        ("Not used", "Not used "),
        ("[\"crates/gone\"]", "[]"),
        ("[\"crates/gone\"]", "[\"crates/other\"]"),
        ("[\"crates/gone\"]", "[\"crates/gon\"]"),
        ("[\"crates/gone\"]", "[\"/crates/gone\"]"),
        ("[\"crates/gone\"]", "[\"crates/gone\", \"../gone\"]"),
        ("[\"crates/gone\"]", "[\"crates/gone\", \":/gone\"]"),
        ("[\"crates/gone\"]", "[\"crates/gone\", \"crates//gone\"]"),
        ("src/lib.rs", "src/lib.txt"),
        ("cli gone", "cli "),
        ("cli gone", "screen apps/studio/exact/home"),
        ("cli gone", "mcp gone"),
        ("cli gone", "checker gone"),
        ("cli gone", "replica gone"),
        ("cli gone", "gone"),
        (" CellAuthz Reads", ""),
        ("GET /v1", "TRACE /v1"),
        ("GET /v1", "GET v1"),
        ("reason =", "note = \"x\"\nreason ="),
        ("reason =", "features = []\nreason ="),
        ("[\"crates/gone/src/lib.rs\"]", "[]"),
    ] {
        let changed = good.replacen(from, to, 1);
        assert_ne!(changed, good);
        assert!(
            Contracts::parse(&format!("{SPEC}{changed}")).is_err(),
            "{from} -> {to}"
        );
    }
    let twice = format!("{SPEC}{good}{}", good.replace("example", "second"));
    assert!(Contracts::parse(&twice).is_err());
    let empty = toml::Value::Table(toml::Table::new());
    assert!(crate::retirements::recorded(empty).is_err());
    Ok(())
}

#[test]
fn the_review_repeats_every_record_as_written() -> Result<(), String> {
    let kinds = [
        "features = [\"gone\"]\n",
        "entries = [\"cli gone\"]\n",
        "units = [\"crates/gone/src/lib.rs\"]\n",
    ];
    for chosen in 1_u8..8 {
        let mut text = "[retired.example]\napproval = \"#12\"\nreason = \"Not used\"\npaths = [\"crates/gone\"]\n".to_owned();
        for (bit, kind) in kinds.iter().enumerate() {
            if chosen
                & 1_u8
                    .checked_shl(u32::try_from(bit).map_err(|e| e.to_string())?)
                    .ok_or("bit")?
                != 0
            {
                text.push_str(kind);
            }
        }
        let written: serde_json::Value = toml::from_str(&text).map_err(|e| e.to_string())?;
        let review = serde_json::to_value(Contracts::parse(&format!("{SPEC}\n{text}"))?)
            .map_err(|e| e.to_string())?;
        assert_eq!(
            review.pointer("/retired/example"),
            written.pointer("/retired/example"),
            "{text}"
        );
    }
    Ok(())
}

#[test]
fn the_snapshots_shrink_only_with_a_record() -> Result<(), String> {
    let text = |error: serde_json::Error| error.to_string();
    let io = |error: std::io::Error| error.to_string();
    let mut smaller: serde_json::Value = serde_json::from_str(MANIFEST).map_err(text)?;
    let mut fewer: serde_json::Value = serde_json::from_str(&cli_contract()?).map_err(text)?;
    let modules = smaller
        .get_mut("modules")
        .and_then(serde_json::Value::as_array_mut)
        .ok_or("modules")?;
    let unit = modules
        .pop()
        .and_then(|name| name.as_str().map(str::to_owned))
        .ok_or("module")?;
    let commands = fewer
        .get_mut("subcommands")
        .and_then(serde_json::Value::as_object_mut)
        .ok_or("commands")?;
    let command = commands.keys().next().cloned().ok_or("command")?;
    commands.remove(&command);
    let folder = tempfile::tempdir().map_err(io)?;
    let root = folder.path();
    let write = |path: &str, content: &str| {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().ok_or("folder")?).map_err(io)?;
        std::fs::write(path, content).map_err(io)
    };
    let names = [
        super::CONTRACTS,
        cli_compat::PATH,
        crate::soundness_guards::VERUS_MANIFEST_PATH,
    ];
    let [contracts, cli, verus] = names;
    write("README.md", "")?;
    for path in [
        crate::laws::MANIFEST,
        crate::ci::size_budget::MANIFEST,
        crate::norn_style::BASELINE,
        crate::baseline_shrink::NON_CODE_LITERALS,
        crate::proofs::FORMAL_CONTROLS,
        crate::proofs::RUNTIME_FAULTS,
    ] {
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(path);
        write(path, &std::fs::read_to_string(source).map_err(io)?)?;
    }
    write(cli, &cli_contract()?)?;
    write(verus, MANIFEST)?;
    git(root, &["init", "-q"])?;
    git(root, &["add", "-A"])?;
    let author = ["-c", "user.name=test", "-c", "user.email=test@invalid"];
    let commit = ["-c", "commit.gpgsign=false", "commit", "-qm", "base"];
    git(root, &[author.as_slice(), commit.as_slice()].concat())?;
    write(cli, &fewer.to_string())?;
    write(verus, &smaller.to_string())?;
    assert_eq!(crate::baseline_shrink::check(root, "HEAD")?.len(), 2);
    let head = "[retired.example]\napproval = \"#12\"\nreason = \"Not used\"\n";
    let both = format!("{head}paths = [{unit:?}]\n");
    for (record, expected) in [
        (String::new(), 2),
        (format!("{both}entries = [\"cli {command}\"]\n"), 1),
        (format!("{both}units = [{unit:?}]\n"), 1),
        (
            format!("{both}units = [{unit:?}]\nentries = [\"cli {command}\"]\n"),
            0,
        ),
    ] {
        write(contracts, &format!("{SPEC}\n{record}"))?;
        let found = crate::baseline_shrink::check(root, "HEAD")?;
        assert_eq!(found.len(), expected, "{record}");
    }
    Ok(())
}

#[test]
fn an_actor_trait_keeps_its_name() -> Result<(), String> {
    for (name, used) in [("Actor", "Actor"), ("Handler", "Handler<Wake>")] {
        for (import, accepted) in [
            (format!("use rivetkit::{name};"), true),
            (format!("use rivetkit::{name} as _;"), true),
            (format!("use rivetkit::{name} as Other;"), false),
            (format!("use rivetkit::{{Action, {name} as Other}};"), false),
            (
                format!("mod inner {{ use rivetkit::{name} as Other; }}"),
                false,
            ),
            (
                format!("#[cfg(test)] mod inner {{ use rivetkit::{name} as Other; }}"),
                true,
            ),
        ] {
            let file = syn::parse_file(&import).map_err(|error| error.to_string())?;
            let found = surfaces::actor_file("actors", &file, &mut Inventory::default());
            assert_eq!(found.is_ok(), accepted, "{import}");
        }
        let inner = format!("mod inner {{ impl {used} for Moved {{ fn create() {{}} }} }}");
        let file = syn::parse_file(&inner).map_err(|error| error.to_string())?;
        let mut inventory = Inventory::default();
        surfaces::actor_file("actors", &file, &mut inventory)?;
        assert!(inventory.entries.contains_key("actor Moved.create"));
    }
    Ok(())
}

#[test]
fn a_new_broader_route_takes_over_no_retired_one() -> Result<(), String> {
    for (id, feature) in &spec()?.features {
        let mut full = record(&feature.entries);
        full.features.insert(id.clone());
        for entry in feature.entries.iter().filter(|entry| entry.contains(" /")) {
            let (method, rest) = entry.split_once(" /").ok_or("route")?;
            let mut parts: Vec<_> = rest.split(' ').next().ok_or("path")?.split('/').collect();
            *parts.last_mut().ok_or("segment")? = "{any}";
            let broad = format!("{method} /{} CellAuthz Reads", parts.join("/"));
            let widen = |contracts: &mut Contracts| -> Result<(), String> {
                let (_, other) = contracts.features.iter_mut().next().ok_or("feature")?;
                other.entries.insert(broad.clone());
                Ok(())
            };
            let mut before = spec()?;
            let mut after = spec()?;
            after.features.remove(id).ok_or("feature")?;
            after.retired = retired(full.clone());
            widen(&mut after)?;
            let expected = feature
                .entries
                .iter()
                .filter_map(|entry| entry.split_once(" /"))
                .filter(|(name, rest)| {
                    let path = format!("/{}", rest.split(' ').next().unwrap_or_default());
                    let template = format!("/{}", parts.join("/"));
                    *name == method && crate::route_authz::template_matches(&template, &path)
                })
                .count();
            assert!(expected > 0);
            assert_eq!(history(&before, &after)?.len(), expected, "{entry} widened");
            let mut approved = spec()?;
            approved.features.remove(id).ok_or("feature")?;
            approved.retired = retired(full.clone());
            assert_eq!(history(&approved, &after)?.len(), expected, "{entry} later");
            widen(&mut before)?;
            assert_eq!(history(&before, &after)?, Vec::new(), "{entry} was broad");
        }
    }
    Ok(())
}
