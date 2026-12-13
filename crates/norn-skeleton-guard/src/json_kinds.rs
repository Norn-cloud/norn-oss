use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::ScanError;
use crate::ci::cache::load_files;
use crate::workspace_files::Entry;
use crate::{Violation, violation};

mod generators;
mod layout;
mod ontology;
pub(crate) mod raw_bytes;
#[expect(
    dead_code,
    reason = "typed JSON shapes are checked by deserialization alone"
)]
mod schema;

use schema::Schema;

pub(crate) const GUARD: &str = "json-kinds";
const VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum JsonKind {
    GuardBaseline,
    VerificationManifest,
    ToolConfig,
    Generated,
    GeneratorOwned,
    Authored,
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
        Authored, Generated, GuardBaseline, Lockfile, TestFixture, ToolConfig, Vendored,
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
        (Exact("crates/norn-api/tests/fixtures/retained-receipt-mutations.json"), TestFixture, Parse),
        (Exact("crates/norn-api/tests/function_receipt_set.json"), TestFixture, Parse),
        (Exact("fixtures/refusal/receipt.admin.json"), TestFixture, Parse),
        (Prefix("crates/norn-builtins/src/schemas/"), Authored, Parse),
        (Prefix("crates/norn-checker/conformance/diagnostic-codes/"), Authored, Parse),
        (Prefix("crates/norn-checker/conformance/messages/"), Authored, Parse),
        (Exact("crates/norn-ir/schema/source_schema_ir.schema.json"), Authored, Parse),
        (Prefix("crates/norn-kernel/schema/"), Authored, Parse),
        (Prefix("crates/norn-formats/tables/"), Authored, Parse),
        (Exact("crates/norn-ir/tests/golden/runtime-decimals.json"), Authored, Parse),
        (Exact("crates/norn-ir/tests/golden/runtime-decimals-document.json"), Authored, Parse),
        (Exact("formal/spock/trace.schema.json"), Authored, Parse),
        (Prefix("crates/norn-projections/schemas/"), Authored, Parse),
        (Prefix("crates/norn-ui-checker/catalog/"), Authored, Parse),
        (Prefix("tools/norn-ts/profile/"), Authored, Parse),
        (Prefix("tools/norn-ts/schema/"), Authored, Parse),
        (Prefix("tools/norn-ts/templates/"), Authored, Parse),
        (Prefix("verification/ontology/"), Authored, Parse),
        (Exact("registry/builtins/norn-builtins.json"), Authored, Parse),
        (Exact("registry/catalog.json"), Authored, Parse),
        (Exact("registry/core/trusted-base.json"), Authored, Parse),
        (Prefix("registry/connections/"), Authored, Parse),
        (Prefix("registry/features/"), Authored, Parse),
        (Prefix("registry/standards/"), Authored, Parse),
        (Exact("registry/packs/agreements/artifacts/agreements.profile.json"), Authored, Parse),
        (Exact("registry/packs/goals/artifacts/goals.profile.json"), Authored, Parse),
        (Exact("registry/packs/governance/artifacts/governance.profile.json"), Authored, Parse),
        (Exact("registry/packs/quantity-units/artifacts/norn.ontology-pack.quantity-units.json"), Authored, Parse),
        (Exact("registry/packs/business-treasury/src/treasury.amounts.json"), Authored, Parse),
        (Exact("registry/packs/ml/promote.approval.json"), Authored, Parse),
        (Exact("registry/packs/sources/report.json"), Authored, Parse),
        (Suffix("/synthetic.json"), Authored, Parse),
        (Suffix("/norn.json"), Authored, Parse),
        (Dir("scenarios"), Authored, Parse),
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
    if let Some(generator) = generators::owner(path) {
        let check = if generator.exactness == generators::Exactness::CanonicalBytes {
            Check::Canonical
        } else {
            Check::Parse
        };
        return Some((JsonKind::GeneratorOwned, check));
    }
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

const SOURCES: [&str; 10] = [
    include_str!("json_kinds.rs"),
    include_str!("json_kinds/generators.rs"),
    include_str!("json_kinds/schema.rs"),
    include_str!("json_kinds/layout.rs"),
    include_str!("json_kinds/ontology.rs"),
    include_str!("json_kinds/ontology/projection.rs"),
    include_str!("json_kinds/ontology/obligations.rs"),
    include_str!("../../norn-canonical/src/lib.rs"),
    include_str!("../../norn-canonical/src/number.rs"),
    include_str!("../../norn-canonical/src/pretty.rs"),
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
    cache: Option<&Path>,
    jobs: Option<usize>,
    entries: &[Entry],
) -> Result<Report, String> {
    let mut findings = Vec::new();
    let mut counts = BTreeMap::new();
    let mut files = Vec::new();
    let mut owned: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();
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
        if let Some(generator) = generators::owner(path) {
            owned
                .entry(generator.name)
                .or_default()
                .push(path.to_owned());
            let count = counts
                .entry(format!(
                    "{kind:?}/{} ({:?})",
                    generator.name, generator.exactness
                ))
                .or_insert(0_usize);
            *count = count.saturating_add(1);
        }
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
        if !verdict.stable {
            findings.push(violation(
                GUARD,
                format!("{path}: not byte-stable; write sorted two-space JSON or Norn1 bytes"),
            ));
        }
    }
    let ontology = ontology::check(root)?;
    for problem in ontology.problems {
        findings.push(violation(GUARD, problem));
    }
    for problem in generators::prove(root, cache, jobs, &owned, &ontology.covered, fingerprint())? {
        findings.push(violation(GUARD, problem));
    }
    Ok(Report { findings, counts })
}
