use std::collections::BTreeMap;
use std::path::Path;

use super::contracts::Contracts;
use super::surfaces::{self, Inventory};
use super::tests::SPEC;
use super::{CONTRACTS, callers, policy};
use crate::baseline_shrink::{base_blob, git, in_base};
use crate::production_ast::ModuleGraph;
use crate::soundness_guards::VERUS_MANIFEST_PATH;

fn commit(root: &Path) -> Result<(), String> {
    let author = ["-c", "user.name=test", "-c", "user.email=test@invalid"];
    let commit = ["-c", "commit.gpgsign=false", "commit", "-qm", "base"];
    git(root, &[author.as_slice(), commit.as_slice()].concat()).map(drop)
}

fn repository(paths: &[&str]) -> Result<tempfile::TempDir, String> {
    let io = |error: std::io::Error| error.to_string();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let folder = tempfile::tempdir().map_err(io)?;
    for path in paths {
        let target = folder.path().join(path);
        std::fs::create_dir_all(target.parent().ok_or("folder")?).map_err(io)?;
        std::fs::copy(source.join(path), target).map_err(io)?;
    }
    git(folder.path(), &["init", "-q"])?;
    git(folder.path(), &["add", "-A"])?;
    commit(folder.path())?;
    Ok(folder)
}

pub(super) fn requires_each_base_file(
    required: &[&str],
    optional: &[&str],
    run: impl Fn(&Path, &str) -> Result<(), String>,
) -> Result<(), String> {
    let folder = repository(&[required, optional].concat())?;
    let root = folder.path();
    run(root, "HEAD")?;
    for path in required {
        git(root, &["rm", "-q", "--cached", path])?;
        commit(root)?;
        let error = run(root, "HEAD").err().ok_or_else(|| (*path).to_owned())?;
        assert!(
            error.contains(path) && error.contains("lacks this required file"),
            "{path}: {error}"
        );
        git(root, &["add", path])?;
        commit(root)?;
    }
    run(root, "HEAD")
}

#[test]
fn a_ratchet_without_its_base_file_is_an_error() -> Result<(), String> {
    requires_each_base_file(
        &[
            crate::cli_compat::PATH,
            VERUS_MANIFEST_PATH,
            crate::laws::MANIFEST,
            crate::ci::size_budget::MANIFEST,
            crate::norn_style::BASELINE,
            crate::baseline_shrink::NON_CODE_LITERALS,
        ],
        &[CONTRACTS],
        |root, base| {
            let found = crate::baseline_shrink::check(root, base)?;
            assert_eq!(found, Vec::<crate::Violation>::new());
            Ok(())
        },
    )?;
    requires_each_base_file(&[VERUS_MANIFEST_PATH], &[], |root, base| {
        callers::require_new_callers(root, base, &BTreeMap::new())
    })?;
    requires_each_base_file(
        &[policy::POLICY, policy::PAGE],
        &[&policy::DEFINITIONS[..], &[policy::AUDIT]].concat(),
        |root, base| policy::Policy::load(root)?.compare(root, base, &mut Vec::new()),
    )?;
    let contracts = Contracts::parse(SPEC)?;
    let summaries = BTreeMap::new();
    requires_each_base_file(
        &[CONTRACTS, surfaces::OPENAPI, surfaces::LEGACY_API],
        &[],
        |root, base| {
            let graph = ModuleGraph::new(&summaries);
            contracts
                .compare(root, base, &graph, &Inventory::default(), &mut Vec::new())
                .map(drop)
        },
    )
}

#[test]
fn an_absent_base_file_differs_from_a_failed_read() -> Result<(), String> {
    let folder = repository(&[CONTRACTS])?;
    let root = folder.path();
    let (parent, _) = CONTRACTS.rsplit_once('/').ok_or("parent")?;
    assert_eq!(base_blob(root, "HEAD", CONTRACTS)?.as_deref(), Some(SPEC));
    for absent in ["missing.toml", "*", &format!("{CONTRACTS}/child"), parent] {
        assert_eq!(base_blob(root, "HEAD", absent)?, None, "{absent}");
    }
    assert!(in_base(root, "HEAD", parent)?);
    assert!(!in_base(root, "HEAD", "missing.toml")?);
    assert!(base_blob(root, "no-such-revision", CONTRACTS).is_err());
    for object in [
        format!("HEAD:{CONTRACTS}"),
        format!("HEAD:{parent}"),
        "HEAD^{tree}".to_owned(),
    ] {
        let id = git(root, &["rev-parse", "--verify", &object])?;
        let (folder, file) = id.trim_end().split_at(2);
        let stored = root.join(".git/objects").join(folder).join(file);
        let removed = root.join("removed-object");
        std::fs::rename(&stored, &removed).map_err(|e| e.to_string())?;
        assert!(base_blob(root, "HEAD", CONTRACTS).is_err(), "{object}");
        std::fs::rename(&removed, &stored).map_err(|e| e.to_string())?;
    }
    assert_eq!(base_blob(root, "HEAD", CONTRACTS)?.as_deref(), Some(SPEC));
    Ok(())
}

#[test]
fn sources_and_units_keep_one_sorted_entry_per_line() -> Result<(), String> {
    let found = |text: &str| -> Result<usize, String> {
        let mut out = Vec::new();
        Contracts::parse(text)?.layout(text, &mut out);
        assert!(out.iter().all(|finding| finding.rule == "assurance-layout"));
        Ok(out.len())
    };
    assert_eq!(found(SPEC)?, 0);
    let (head, rest) = SPEC.split_once("\nsources = [\n").ok_or("sources")?;
    let (rows, tail) = rest.split_once("\n]").ok_or("rows")?;
    let lines: Vec<&str> = rows.lines().collect();
    let first = lines.first().ok_or("first")?;
    let mut reversed = lines.clone();
    reversed.reverse();
    for changed in [
        format!("{head}\nsources = [{}]{tail}", lines.concat()),
        format!("{head}\nsources = [\n{}\n]{tail}", reversed.join("\n")),
        format!("{head}\nsources = [\n{first}\n{rows}\n]{tail}"),
        format!("{head}\nsources = [\n{}\n]{tail}", rows.replace("    ", "")),
        format!("{head}\n\"sources\" = [\n{rows}\n]{tail}"),
        format!(
            "{head}\nsources = [\n{}\n]{tail}",
            rows.trim_end_matches(',')
        ),
    ] {
        assert_eq!(found(&changed)?, 1, "{changed}");
    }
    assert_eq!(found(&SPEC.replace("units = [\n]", "units = []"))?, 1);
    Ok(())
}
