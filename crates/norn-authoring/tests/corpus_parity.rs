//! Golden corpus parity and standalone profile checker tests for `norn-authoring`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use norn_testkit::hegel::generators::{from_regex, permutations};

use super::support::{assert_hegel, mount_pinned_packages, mount_ts_dir};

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
        .map(|d| ExpectedDiagnostic {
            code: d.code.clone(),
            start: format!("{}:{}", d.start.line, d.start.column),
            end: format!("{}:{}", d.end.line, d.end.column),
            construct: d.construct.clone(),
        })
        .collect();
    let uses = with_uses.then(|| {
        report
            .uses
            .iter()
            .map(|u| format!("{} {}", u.at, u.symbol))
            .collect()
    });
    ExpectedReport {
        profile: report.profile.clone(),
        diagnostics,
        uses,
    }
}

fn verify_corpus(
    dir: &Path,
    reports: &[FileReport],
    profile: &Profile,
) -> Result<(), Box<dyn std::error::Error>> {
    let (mut used, mut codes) = (BTreeSet::new(), BTreeMap::new());
    for report in reports {
        let fixture = report
            .file
            .strip_prefix("corpus/")
            .ok_or("missing prefix")?;
        let accept = fixture.starts_with("accept/");
        assert_eq!(
            report.diagnostics.is_empty(),
            accept,
            "{fixture}: {:?}",
            report.diagnostics
        );
        let obs: BTreeSet<_> = report.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert!(!obs.contains("NORN-FLOW-TYPE"), "{fixture}");
        codes.insert(fixture, obs);
        if accept {
            used.extend(report.uses.iter().map(|u| u.row.as_str()));
        }
        let path = dir.join(fixture).with_extension("expected.json");
        let expected: ExpectedReport = serde_json::from_slice(&std::fs::read(path)?)?;
        assert_eq!(observed_report(report, accept), expected, "{fixture}");
    }
    for entry in &profile.admitted {
        assert!(used.contains(entry.row.as_str()), "uncovered {}", entry.row);
    }
    for c in &profile.rejected_constructs {
        assert_ne!(c.fixtures.len(), 0);
        for f in &c.fixtures {
            assert!(
                codes
                    .get(f.as_str())
                    .is_some_and(|o| o.contains(c.code.as_str())),
                "{f}: {}",
                c.code
            );
        }
    }
    Ok(())
}

#[test]
fn profile_checker_reports_match_the_ts_corpus_in_any_root_order() {
    assert_hegel(3, |tc| {
        let profile = Profile::load()?;
        let checker = ProfileChecker::new(profile.clone());
        let (root, mut vfs) = mount_pinned_packages(&profile)?;
        let corpus_dir = root.join("corpus");
        mount_ts_dir(&mut vfs, &corpus_dir.join("support"), "/corpus/support")?;
        let accept = mount_ts_dir(&mut vfs, &corpus_dir.join("accept"), "/corpus/accept")?;
        let reject = mount_ts_dir(&mut vfs, &corpus_dir.join("reject"), "/corpus/reject")?;
        assert!(!accept.is_empty() && !reject.is_empty());
        let mut root_paths = Vec::new();
        for (group, names) in [("accept", accept), ("reject", reject)] {
            root_paths.extend(names.into_iter().map(|n| format!("/corpus/{group}/{n}")));
        }
        let root_paths = tc.draw(permutations(root_paths));
        let root_slices: Vec<&str> = root_paths.iter().map(String::as_str).collect();
        let program = AuthoringProgram::new(vfs, &root_slices, profile.clone())?
            .with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);
        let reports = checker.check_program(&program, &root_slices)?;
        assert_eq!(reports.len(), root_paths.len());
        let reported: BTreeSet<_> = reports.iter().map(|r| format!("/{}", r.file)).collect();
        assert_eq!(reported, root_paths.into_iter().collect());
        verify_corpus(&corpus_dir, &reports, &profile)
    });
}

#[test]
fn export_path_probes_resolve_to_recorded_identities_in_any_order() {
    assert_hegel(3, |tc| {
        let profile = Profile::load()?;
        let (_, mut vfs) = mount_pinned_packages(&profile)?;
        let checker = ProfileChecker::new(profile.clone());
        let probes: Vec<_> = profile
            .admitted
            .iter()
            .map(|e| (e.probe.as_str(), e.symbol.as_str()))
            .chain(
                profile
                    .rejected
                    .iter()
                    .map(|e| (e.probe.as_str(), e.symbol.as_str())),
            )
            .collect();
        let probes = tc.draw(permutations(probes));
        let mut lines: Vec<String> = [
            "import * as effect from \"effect\"",
            "import * as ai from \"effect/ai\"",
            "import * as units from \"@norn/units\"",
            "import * as traits from \"@norn/traits\"",
            "import * as norn from \"@norn/authoring\"",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        for (idx, &(probe, _)) in probes.iter().enumerate() {
            lines.push(format!("export const p{idx} = {probe}"));
        }
        lines.push(String::new());
        vfs.add_file("/probe.ts", lines.join("\n"))?;
        let program = AuthoringProgram::new(vfs, &["/probe.ts"], profile.clone())?
            .with_effect_dist_prefix(PINNED_EFFECT_DIST_PREFIX);
        let actual: Vec<_> = checker
            .resolve_initializers(&program, "/probe.ts")?
            .into_iter()
            .map(|(_, id)| id)
            .collect();
        let expected: Vec<_> = probes.iter().map(|&(_, s)| Some(s.to_owned())).collect();
        assert_eq!(actual, expected);
        Ok(())
    });
}

#[test]
fn standalone_in_memory_profile_checks_enforced_without_disk_packages() {
    assert_hegel(4, |tc| {
        let generated = tc.draw(from_regex("/app/e[a-z]{5}[.]ts").fullmatch(true));
        let checker = ProfileChecker::new(Profile::load()?);
        let mut vfs = BoundedVfs::default();
        vfs.add_file("/support/bad.ts", "export const now = Date.now()\n")?;
        vfs.add_file(&generated, include_str!("fixtures/standalone-reject.ts"))?;
        let reports = checker.check_vfs(vfs, &[generated.as_str()], None)?;
        let report = reports.first().ok_or("expected one FileReport")?;
        let codes: Vec<_> = report.diagnostics.iter().map(|d| d.code.as_str()).collect();
        for req in [
            "NORN-FLOW-IMPORT",
            "NORN-FLOW-MODULE",
            "NORN-FLOW-CAPTURE",
            "NORN-FLOW-EXPRESSION",
        ] {
            assert!(codes.contains(&req), "missing {req} in {codes:?}");
        }
        assert!(
            report
                .uses
                .iter()
                .any(|u| u.symbol == "@norn/authoring#Norn.fn")
        );
        Ok(())
    });
}
