use std::collections::BTreeMap;
use std::path::Path;

use super::contracts::Contracts;
use super::surfaces::{self, Inventory};
use crate::Violation;
use crate::cli_compat;
use crate::retirements::{Retirement, Retirements};

const SPEC: &str = include_str!("../../../../verification/engine/contracts.toml");
const OPENAPI: &str = include_str!("../../../../sdks/openapi/norn-api.openapi.json");
const CLI: &str = include_str!("../../../norn-cli/cli.contract.json");
const GONE: &str = "crates/removed-by-the-test";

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
    let old = Contracts::parse(SPEC)?;
    let mut removable = 0_usize;
    for (id, feature) in &old.features {
        let mut new = Contracts::parse(SPEC)?;
        new.features.remove(id).ok_or("feature")?;
        assert_eq!(regressions(&old, &new), 1, "{id}");
        let mut full = record(&feature.entries);
        full.features.insert(id.clone());
        new.retired = retired(full.clone());
        if new.retired.validate().is_err() {
            assert!(feature.entries.iter().any(|entry| {
                ["screen ", "mcp ", "checker ", "replica "]
                    .iter()
                    .any(|kind| entry.starts_with(kind))
            }));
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
        full.features.clear();
        new.retired = retired(full);
        assert_eq!(regressions(&old, &new), 1, "{id} not named");
    }
    assert!(removable > 20, "{removable}");
    Ok(())
}

#[test]
fn a_retired_entry_is_gone_from_every_feature_and_from_the_code() -> Result<(), String> {
    let old = Contracts::parse(SPEC)?;
    for (id, feature) in &old.features {
        for entry in &feature.entries {
            let mut new = Contracts::parse(SPEC)?;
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
    let old = Contracts::parse(SPEC)?;
    for (id, layer) in &old.layers {
        for unit in &layer.units {
            let mut new = Contracts::parse(SPEC)?;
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
        }
    }
    Ok(())
}

#[test]
fn a_caller_leaves_a_kept_proof_only_with_its_deleted_file() -> Result<(), String> {
    let old = Contracts::parse(SPEC)?;
    for (id, layer) in &old.layers {
        for (binding, sites) in layer.callers.iter().filter(|(_, sites)| sites.len() > 1) {
            for site in sites {
                let (file, _) = site.split_once("::").ok_or("caller")?;
                let mut new = Contracts::parse(SPEC)?;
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
            }
        }
    }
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
    let contracts = Contracts::parse(SPEC)?;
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
        let mut new = Contracts::parse(SPEC)?;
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
    let snapshot: serde_json::Value = serde_json::from_str(CLI).map_err(text)?;
    let old: cli_compat::Command = serde_json::from_str(CLI).map_err(text)?;
    let mut commands = Vec::new();
    command_paths(&snapshot, "", &mut commands);
    assert!(commands.len() > 20);
    for path in commands {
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
            (retired(record([&entry])), 0),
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
    let base = Contracts::parse(SPEC)?;
    for (id, feature) in &base.features {
        let mut full = record(&feature.entries);
        full.features.insert(id.clone());
        let mut new = Contracts::parse(SPEC)?;
        new.features.remove(id).ok_or("feature")?;
        new.retired = retired(full.clone());
        if new.retired.validate().is_err() {
            continue;
        }
        let items = feature.entries.len().saturating_add(1);
        let mut later = Contracts::parse(SPEC)?;
        later.features.remove(id).ok_or("feature")?;
        assert_eq!(
            history(&new, &later)?.len(),
            items.saturating_add(1),
            "{id} forgotten"
        );
        later.retired = new.retired.clone();
        assert_eq!(history(&new, &later)?, Vec::new(), "{id} kept");
        later.retired = Retirements(BTreeMap::from([("other".to_owned(), full.clone())]));
        assert!(!history(&new, &later)?.is_empty(), "{id} renamed");
        let mut reworded = full.clone();
        reworded.approval = "#2".to_owned();
        later.retired = retired(reworded);
        assert_eq!(history(&new, &later)?.len(), 1, "{id} approval");
        let mut without = Contracts::parse(SPEC)?;
        without.features.remove(id).ok_or("feature")?;
        assert_eq!(
            history(&without, &new)?.len(),
            items,
            "{id} was never there"
        );
        let mut returned = Contracts::parse(SPEC)?;
        let mut path = full;
        path.features.clear();
        path.entries.clear();
        returned.retired = retired(path);
        assert_eq!(history(&new, &returned)?, Vec::new(), "{id} returned");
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
        assert_eq!(review.get("retired"), written.get("retired"), "{text}");
    }
    Ok(())
}
