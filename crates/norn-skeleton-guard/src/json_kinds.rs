use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ScanError;
use crate::ci::cache::load_files;
use crate::workspace_files::Entry;
use crate::{Violation, violation};

mod backlog;
mod layout;
pub(crate) mod raw_bytes;
#[expect(
    dead_code,
    reason = "typed JSON shapes are checked by deserialization alone"
)]
mod schema;

use schema::Schema;

pub(crate) const GUARD: &str = "json-kinds";
const BACKLOG: &str = "json_kinds/backlog.rs";
const VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum JsonKind {
    GuardBaseline,
    VerificationManifest,
    ToolConfig,
    Generated,
    Lockfile,
    TestFixture,
    Vendored,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Check {
    Typed(Schema),
    Canonical,
    Parse,
    ToolOwned,
}

#[derive(Clone, Copy)]
enum Pattern {
    Exact(&'static str),
    Prefix(&'static str),
    Suffix(&'static str),
    Dir(&'static str),
    NamePrefix(&'static str),
    NameContains(&'static str),
}

impl Pattern {
    fn matches(self, path: &str) -> bool {
        let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
        match self {
            Self::Exact(exact) => path == exact,
            Self::Prefix(prefix) => path.starts_with(prefix),
            Self::Suffix(suffix) => path.ends_with(suffix),
            Self::Dir(dir) => parent.split('/').any(|segment| segment == dir),
            Self::NamePrefix(prefix) => name.starts_with(prefix),
            Self::NameContains(part) => name.contains(part),
        }
    }
}

#[rustfmt::skip]
const RULES: &[(Pattern, JsonKind, Check)] = {
    use Check::{Canonical, Parse, ToolOwned, Typed};
    use JsonKind::{
        Generated, GuardBaseline, Lockfile, TestFixture, ToolConfig, Vendored,
        VerificationManifest,
    };
    use Pattern::{Dir, Exact, NameContains, NamePrefix, Prefix, Suffix};
    &[
        (Prefix("vendor/"), Vendored, Parse),
        (Prefix("third_party/"), Vendored, Parse),
        (Dir("node_modules"), Vendored, ToolOwned),
        (Suffix(".ndjson"), TestFixture, Parse),
        (Exact("crates/norn-skeleton-guard/baseline.json"), GuardBaseline, Typed(Schema::Skeleton)),
        (Exact("crates/norn-skeleton-guard/dead-variant-baseline.json"), GuardBaseline, Typed(Schema::Names)),
        (Exact("crates/norn-skeleton-guard/script-allowlist.json"), GuardBaseline, Typed(Schema::Names)),
        (Exact("crates/norn-skeleton-guard/shelfware-baseline.json"), GuardBaseline, Typed(Schema::Names)),
        (Exact("crates/norn-skeleton-guard/disclosure-boundary-baseline.json"), GuardBaseline, Typed(Schema::Counts)),
        (Exact("crates/norn-skeleton-guard/law-admit-baseline.json"), GuardBaseline, Typed(Schema::Counts)),
        (Exact("crates/norn-skeleton-guard/no-float-money-baseline.json"), GuardBaseline, Typed(Schema::Counts)),
        (Exact("crates/norn-skeleton-guard/perf-antipattern-baseline.json"), GuardBaseline, Typed(Schema::Counts)),
        (Exact("crates/norn-skeleton-guard/lint-pin.json"), GuardBaseline, Typed(Schema::LintPin)),
        (Exact("crates/norn-skeleton-guard/loc-baseline.json"), GuardBaseline, Typed(Schema::Loc)),
        (Exact("crates/norn-skeleton-guard/md-doc-baseline.json"), GuardBaseline, Typed(Schema::Markdown)),
        (Exact("crates/norn-skeleton-guard/quality-baseline.json"), GuardBaseline, Typed(Schema::Quality)),
        (Exact("crates/norn-skeleton-guard/test-loc-baseline.json"), GuardBaseline, Typed(Schema::TestLoc)),
        (Exact("crates/norn-skeleton-guard/zen-pin.json"), GuardBaseline, Typed(Schema::ZenPin)),
        (Exact(".github/name-gate.json"), GuardBaseline, Typed(Schema::NameGate)),
        (Exact("packages/norn-sdk/boundary.json"), GuardBaseline, Typed(Schema::SdkBoundary)),
        (Exact("sdks/boundary.json"), GuardBaseline, Typed(Schema::SdksBoundary)),
        (Exact("crates/norn-skeleton-guard/verus-manifest.json"), VerificationManifest, Typed(Schema::Verus)),
        (Exact("verification/kernel-v2/manifest.json"), VerificationManifest, Typed(Schema::KernelManifest)),
        (Prefix("verification/profiles/"), VerificationManifest, Typed(Schema::ProofProfile)),
        (Exact("sdks/python/regression/norn_regression/evaluator_pins.json"), Lockfile, Typed(Schema::EvaluatorPins)),
        (Suffix(".lock.json"), Lockfile, Parse),
        (Exact("tools/norn-ts/package.json"), ToolConfig, Typed(Schema::PackageJson)),
        (Exact("tools/lint/package.json"), ToolConfig, Typed(Schema::PackageJson)),
        (Exact("packages/norn-sdk/package.json"), ToolConfig, Typed(Schema::PackageJson)),
        (NamePrefix("tsconfig"), ToolConfig, Typed(Schema::TsConfig)),
        (Suffix(".jsonc"), ToolConfig, ToolOwned),
        (Exact("tools/lint/oxlint.json"), ToolConfig, Parse),
        (Dir("golden"), Generated, Canonical),
        (Dir("snapshots"), Generated, Canonical),
        (Prefix("crates/norn-checker/conformance/"), Generated, Canonical),
        (Suffix(".schema.json"), Generated, Canonical),
        (Dir("schema"), Generated, Canonical),
        (Dir("schemas"), Generated, Canonical),
        (Dir("generated"), Generated, Canonical),
        (NameContains("receipt"), Generated, Canonical),
        (Prefix("registry/"), Generated, Canonical),
        (Prefix("sdks/openapi/"), Generated, Canonical),
        (Prefix("tools/norn-ts/profile/"), Generated, Canonical),
        (Prefix("tools/norn-ts/templates/"), Generated, Canonical),
        (Exact("crates/norn-cli/cli.contract.json"), Generated, Canonical),
        (Prefix("crates/norn-ui-checker/catalog/"), Generated, Canonical),
        (Prefix("crates/norn-formats/tables/"), Generated, Canonical),
        (Prefix("verification/ontology/packs/"), Generated, Canonical),
        (Exact("verification/ontology/registry-v0.json"), Generated, Canonical),
        (Prefix("fixtures/"), TestFixture, Parse),
        (Dir("fixtures"), TestFixture, Parse),
        (Dir("tests"), TestFixture, Parse),
        (Dir("test"), TestFixture, Parse),
        (Dir("corpus"), TestFixture, Parse),
        (Dir("traces"), TestFixture, Parse),
        (Dir("examples"), TestFixture, Parse),
    ]
};

fn json(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|ext| matches!(ext, "json" | "jsonc" | "ndjson"))
}

fn classify(path: &str) -> Option<(JsonKind, Check)> {
    RULES
        .iter()
        .find(|(pattern, _, _)| pattern.matches(path))
        .map(|&(_, kind, check)| (kind, check))
}

#[derive(Serialize, Deserialize)]
struct Verdict {
    version: u32,
    problem: Option<String>,
    stable: bool,
}

fn parse_all(rel: &Path, text: &str) -> Result<(), String> {
    if rel.extension().is_some_and(|ext| ext == "ndjson") {
        for (index, line) in text.lines().enumerate() {
            if !line.trim().is_empty() {
                serde_json::from_str::<serde::de::IgnoredAny>(line)
                    .map_err(|err| format!("line {}: {err}", index.saturating_add(1)))?;
            }
        }
        return Ok(());
    }
    serde_json::from_str::<serde::de::IgnoredAny>(text)
        .map(drop)
        .map_err(|err| err.to_string())
}

fn judge(rel: &Path, text: &str) -> Verdict {
    let check = rel.to_str().and_then(classify).map(|(_, check)| check);
    let (problem, stable) = match check {
        Some(Check::Typed(schema)) => (schema.validate(text).err(), true),
        Some(Check::Canonical) => match layout::stable(text.as_bytes()) {
            Ok(stable) => (None, stable),
            Err(err) => (Some(err), true),
        },
        Some(Check::Parse) => (parse_all(rel, text).err(), true),
        Some(Check::ToolOwned) | None => (None, true),
    };
    Verdict {
        version: VERSION,
        problem,
        stable,
    }
}

const SOURCES: [&str; 5] = [
    include_str!("json_kinds.rs"),
    include_str!("json_kinds/schema.rs"),
    include_str!("json_kinds/layout.rs"),
    include_str!("../../norn-canonical/src/lib.rs"),
    include_str!("../../norn-canonical/src/number.rs"),
];

fn fingerprint() -> &'static str {
    static DIGEST: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DIGEST.get_or_init(|| {
        let mut hasher = Sha256::new();
        for source in SOURCES {
            hasher.update(source.as_bytes());
        }
        hex::encode(hasher.finalize()).chars().take(16).collect()
    })
}

fn namespace(rel: &Path) -> String {
    let check = rel
        .to_str()
        .and_then(classify)
        .map(|(_, check)| match check {
            Check::Typed(schema) => schema.tag(),
            Check::Canonical => "canonical".to_owned(),
            Check::Parse => "parse".to_owned(),
            Check::ToolOwned => "tool".to_owned(),
        });
    format!("json/{}-{}", check.unwrap_or_default(), fingerprint())
}

pub(crate) struct Report {
    pub(crate) findings: Vec<Violation>,
    pub(crate) counts: BTreeMap<String, usize>,
}

fn present(root: &Path, path: &str) -> Result<bool, String> {
    match root.join(path).symlink_metadata() {
        Ok(meta) => Ok(meta.is_file()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(format!("{path}: {err}")),
    }
}

pub(crate) fn check(
    root: &Path,
    base: Option<&str>,
    cache: Option<&Path>,
    jobs: Option<usize>,
    entries: &[Entry],
) -> Result<Report, String> {
    crate::baseline_shrink::frozen_lines(root, base, BACKLOG)?;
    let mut findings = Vec::new();
    let mut counts = BTreeMap::new();
    let mut files = Vec::new();
    for entry in entries {
        let path = entry.path.as_str();
        if !json(path) || !present(root, path)? {
            continue;
        }
        let Some((kind, check)) = classify(path) else {
            findings.push(violation(
                GUARD,
                format!(
                    "{path}: unclassified JSON; give it a JsonKind or convert it to typed code"
                ),
            ));
            continue;
        };
        let count = counts.entry(format!("{kind:?}")).or_insert(0_usize);
        *count = count.saturating_add(1);
        if check != Check::ToolOwned {
            files.push(root.join(path));
        }
    }
    let (verdicts, _) = load_files(
        root,
        &files,
        cache.map(|dir| (dir, "json-")),
        &|rel: &Path, text: &str| Ok::<_, ScanError>(judge(rel, text)),
        &|verdict: &Verdict| verdict.version == VERSION,
        &namespace,
        jobs,
    )
    .map_err(|err| err.to_string())?;
    for (rel, verdict) in &verdicts {
        let path = rel.display();
        if let Some(problem) = &verdict.problem {
            findings.push(violation(GUARD, format!("{path}: {problem}")));
        }
        let listed = backlog::NONCANONICAL
            .iter()
            .any(|listed| Path::new(listed) == rel.as_path());
        match (verdict.stable, listed) {
            (false, false) => findings.push(violation(
                GUARD,
                format!("{path}: not byte-stable; write sorted two-space JSON or Norn1 bytes"),
            )),
            (true, true) => findings.push(violation(
                GUARD,
                format!("{path}: remove the stale non-canonical exception"),
            )),
            _ => {}
        }
    }
    let present: Vec<PathBuf> = verdicts.into_keys().collect();
    for listed in backlog::NONCANONICAL {
        if !present.iter().any(|rel| rel == Path::new(listed)) {
            findings.push(violation(
                GUARD,
                format!("{listed}: remove the stale non-canonical exception"),
            ));
        }
    }
    Ok(Report { findings, counts })
}
