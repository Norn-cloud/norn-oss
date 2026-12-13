//! Golden corpus parity and standalone profile checker tests for `norn-authoring`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use norn_testkit::hegel::generators::from_regex;

use super::support::{assert_hegel, assert_oracle, mount_pinned_packages, mount_ts_dir};

use norn_authoring::{
    AuthoringProgram, BoundedVfs, FileReport, PINNED_EFFECT_DIST_PREFIX, Profile, ProfileChecker,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ExpectedDiagnostic {
    code: String,
    start: String,
    end: String,
    construct: String,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct ExpectedReport {
    profile: String,
    diagnostics: Vec<ExpectedDiagnostic>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    uses: Option<Vec<String>>,
}

fn observed_report(report: &FileReport, with_uses: bool) -> ExpectedReport {
    let diagnostics = report
        .diagnostics
        .iter()
        .map(|diag| ExpectedDiagnostic {
            code: diag.code.clone(),
            start: format!("{}:{}", diag.start.line, diag.start.column),
            end: format!("{}:{}", diag.end.line, diag.end.column),
            construct: diag.construct.clone(),
        })
        .collect();
    let uses = with_uses.then(|| {
        report
            .uses
            .iter()
            .map(|usage| format!("{} {}", usage.at, usage.symbol))
            .collect()
    });
    ExpectedReport {
        profile: report.profile.clone(),
        diagnostics,
        uses,
    }
}

fn check_oracle(
    dir: &Path,
    reports: &[FileReport],
    profile: &Profile,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut used = BTreeSet::new();
    let mut codes = BTreeMap::new();
    for report in reports {
        let fixture = report
            .file
            .strip_prefix("corpus/")
            .ok_or("missing corpus path prefix")?;
        let accept = fixture.starts_with("accept/");
        assert_eq!(
            report.diagnostics.is_empty(),
            accept,
            "{fixture}: {:?}",
            report.diagnostics
        );
        let observed_codes: BTreeSet<_> =
            report.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert!(!observed_codes.contains("NORN-FLOW-TYPE"), "{fixture}");
        codes.insert(fixture, observed_codes);
        if accept {
            used.extend(report.uses.iter().map(|u| u.row.as_str()));
        }
        let path = dir.join(fixture).with_extension("expected.json");
        let expected: ExpectedReport = serde_json::from_slice(&std::fs::read(path)?)?;
        assert_oracle!(fixture, observed_report(report, accept), expected);
    }
    for entry in &profile.admitted {
        assert!(
            used.contains(entry.row.as_str()),
            "uncovered row {}",
            entry.row
        );
    }
    for construct in &profile.rejected_constructs {
        assert_ne!(construct.fixtures, Vec::<String>::new());
        for fixture in &construct.fixtures {
            assert!(
                codes
                    .get(fixture.as_str())
                    .is_some_and(|observed| observed.contains(construct.code.as_str())),
                "{fixture}: missing {} for {}",
                construct.code,
                construct.construct
            );
        }
    }
    Ok(())
}

#[test]
fn oracle_golden_corpus_parity_matches_ts_profile_checker() -> Result<(), Box<dyn std::error::Error>>
{
    let profile = Profile::load()?;
    let checker = ProfileChecker::new(profile.clone());
    let (root, mut vfs) = mount_pinned_packages(&profile)?;
    let corpus_dir = root.join("corpus");
    mount_ts_dir(&mut vfs, &corpus_dir.join("support"), "/corpus/support")?;
    let accept_names = mount_ts_dir(&mut vfs, &corpus_dir.join("accept"), "/corpus/accept")?;
    let reject_names = mount_ts_dir(&mut vfs, &corpus_dir.join("reject"), "/corpus/reject")?;
    assert!(!accept_names.is_empty(), "expected accept corpus fixtures");
    assert!(!reject_names.is_empty(), "expected reject corpus fixtures");

    let root_paths: Vec<String> = [("accept", accept_names), ("reject", reject_names)]
        .into_iter()
        .flat_map(|(group, names)| {
            names
                .into_iter()
                .map(move |name| format!("/corpus/{group}/{name}"))
        })
        .collect();
    let root_slices: Vec<&str> = root_paths.iter().map(String::as_str).collect();

    let program = AuthoringProgram::new(vfs, &root_slices, profile.clone())?
        .with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);
    let reports = checker.check_program(&program, &root_slices)?;
    assert_eq!(reports.len(), root_paths.len());
    let reported: BTreeSet<_> = reports
        .iter()
        .map(|report| format!("/{}", report.file))
        .collect();
    assert_eq!(reported, root_paths.into_iter().collect());

    check_oracle(&corpus_dir, &reports, &profile)
}

#[test]
fn oracle_export_path_probes_resolve_to_recorded_identities()
-> Result<(), Box<dyn std::error::Error>> {
    let profile = Profile::load()?;
    let (_, mut vfs) = mount_pinned_packages(&profile)?;
    let checker = ProfileChecker::new(profile.clone());

    let mut probes: Vec<(&str, &str)> = Vec::new();
    for entry in &profile.admitted {
        probes.push((entry.probe.as_str(), entry.symbol.as_str()));
    }
    for entry in &profile.rejected {
        probes.push((entry.probe.as_str(), entry.symbol.as_str()));
    }

    let mut lines = vec![
        "import * as effect from \"effect\"".to_owned(),
        "import * as ai from \"effect/ai\"".to_owned(),
        "import * as units from \"@norn/units\"".to_owned(),
        "import * as traits from \"@norn/traits\"".to_owned(),
        "import * as norn from \"@norn/authoring\"".to_owned(),
    ];
    for (idx, &(probe, _)) in probes.iter().enumerate() {
        lines.push(format!("export const p{idx} = {probe}"));
    }
    let expected: Vec<Option<String>> = probes
        .iter()
        .map(|&(_, symbol)| Some(symbol.to_owned()))
        .collect();
    lines.push(String::new());
    let source = lines.join("\n");

    vfs.add_file("/probe.ts", source)?;

    let program = AuthoringProgram::new(vfs, &["/probe.ts"], profile)?
        .with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);
    let resolved = checker.resolve_initializers(&program, "/probe.ts")?;
    let actual: Vec<Option<String>> = resolved.into_iter().map(|(_, id)| id).collect();
    assert_oracle!(probes, actual, expected);
    Ok(())
}

#[test]
fn standalone_in_memory_profile_checks_enforced_without_disk_packages() {
    assert_hegel(4, |tc| {
        let generated = tc.draw(from_regex("/app/e[a-z]{5}[.]ts").fullmatch(true));
        let profile = Profile::load()?;
        let checker = ProfileChecker::new(profile);
        let mut vfs = BoundedVfs::default();
        vfs.add_file("/support/bad.ts", "export const now = Date.now()\n")?;
        vfs.add_file(
            generated.as_str(),
            include_str!("fixtures/standalone-reject.ts"),
        )?;
        let reports = checker.check_vfs(vfs, &[generated.as_str()], None)?;
        let report = reports.first().ok_or("expected one FileReport")?;
        let codes: Vec<&str> = report
            .diagnostics
            .iter()
            .map(|diag| diag.code.as_str())
            .collect();
        for required in [
            "NORN-FLOW-IMPORT",
            "NORN-FLOW-MODULE",
            "NORN-FLOW-CAPTURE",
            "NORN-FLOW-EXPRESSION",
        ] {
            assert!(codes.contains(&required), "missing {required} in {codes:?}");
        }
        assert!(
            report
                .uses
                .iter()
                .any(|usage| usage.symbol == "@norn/authoring#Norn.fn"),
            "expected admitted Norn.fn symbol use, got: {:?}",
            report.uses
        );
        Ok(())
    });
}
