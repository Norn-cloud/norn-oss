//! Configuration shared by the check and report commands.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::loc_cap::MAX_NON_TEST_LOC;

/// Repository path of the typed guard settings.
pub const SOURCE: &str = "crates/norn-skeleton-guard/src/config.rs";

/// Guard settings with defaults for omitted sections and keys.
#[derive(Debug, Default)]
pub struct Config {
    /// Source and function limits.
    pub limits: Limits,
    /// Crate and workspace size limits.
    pub workspace_shape: WorkspaceShape,
    /// Clone matching and enforcement settings.
    pub clones: Clones,
    /// Structured test audit settings.
    pub tests: Tests,
    /// Script allowlist location.
    pub script_hygiene: ScriptHygiene,
    /// Shelfware baseline location.
    pub runtime_reachability: RuntimeReachability,
    /// Baseline locations for the production AST guards.
    pub production_ast: ProductionAst,
}

/// Source and function limits.
#[derive(Debug)]
pub struct Limits {
    /// Maximum non-test lines per file.
    pub max_file_loc: usize,
    /// Maximum physical lines in a function body, including braces.
    pub max_fn_loc: usize,
    /// Maximum cyclomatic complexity per function.
    pub max_fn_complexity: u32,
    /// Maximum Change Risk Anti-Patterns score for instrumented functions.
    pub max_crap: f64,
    /// Whether non-doc comments are permitted.
    pub allow_non_doc_comments: bool,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_file_loc: MAX_NON_TEST_LOC,
            max_fn_loc: 100,
            max_fn_complexity: 15,
            max_crap: 30.0,
            allow_non_doc_comments: false,
        }
    }
}

/// Size thresholds for first-party crates.
#[derive(Debug)]
pub struct WorkspaceShape {
    /// Minimum non-test LOC per crate.
    pub min_crate_loc: usize,
    /// Maximum non-test LOC per crate.
    pub max_crate_loc: usize,
    /// Inclusive band for the workspace mean non-test LOC per crate.
    pub loc_per_crate_band: [usize; 2],
}

impl Default for WorkspaceShape {
    fn default() -> Self {
        Self {
            min_crate_loc: 500,
            max_crate_loc: 25_000,
            loc_per_crate_band: [2_000, 20_000],
        }
    }
}

/// Enforcement policy for duplicate functions.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CloneMode {
    /// Report matches without failing.
    #[default]
    Advisory,
    /// Fail when any match is found.
    Deny,
}

/// Clone matching settings.
#[derive(Debug)]
pub struct Clones {
    /// Minimum non-whitespace, non-comment tokens in the function body.
    pub min_tokens: usize,
    /// Minimum non-empty lines inside the function body, excluding outer braces.
    pub min_lines: usize,
    /// Minimum Jaccard similarity, from zero to one inclusive.
    pub similarity_threshold: f64,
    /// Compare functions across different files when true, within each file otherwise.
    pub cross_file: bool,
    /// Enforcement policy for matched functions.
    pub mode: CloneMode,
}

impl Default for Clones {
    fn default() -> Self {
        Self {
            min_tokens: 50,
            min_lines: 5,
            similarity_threshold: 0.85,
            cross_file: true,
            mode: CloneMode::Advisory,
        }
    }
}

/// Structured test markers understood by the audit.
#[derive(Clone, Copy, Debug, Deserialize, Ord, PartialOrd, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Paradigm {
    /// Property-based tests using Hegel.
    Hegel,
    /// Property-based tests using proptest or `norn_testkit` runners.
    Proptest,
    /// Snapshot tests using `insta` or `expect-test`.
    ExpectTest,
    /// Dynamic partial-order reduction tests.
    Dpor,
    /// Proofs using Verus.
    Verus,
    /// Tests iterating over a case table.
    Table,
    /// Finite or differential tests against an independent oracle.
    Oracle,
}

impl Paradigm {
    pub(crate) const ALL: [Self; 7] = [
        Self::Hegel,
        Self::Proptest,
        Self::ExpectTest,
        Self::Dpor,
        Self::Verus,
        Self::Table,
        Self::Oracle,
    ];
}

/// Structured test audit settings.
#[derive(Debug)]
pub struct Tests {
    /// Markers that qualify a test as structured.
    pub allowed_paradigms: Vec<Paradigm>,
}

impl Default for Tests {
    fn default() -> Self {
        Self {
            allowed_paradigms: Paradigm::ALL.to_vec(),
        }
    }
}

/// Settings for the mandatory script hygiene guard.
#[derive(Debug)]
pub struct ScriptHygiene {
    /// Repository-relative path to the script allowlist.
    pub allowlist: PathBuf,
}

impl Default for ScriptHygiene {
    fn default() -> Self {
        Self {
            allowlist: crate::script_hygiene::ALLOWLIST.into(),
        }
    }
}

/// Settings for the mandatory runtime reachability guard.
#[derive(Debug)]
pub struct RuntimeReachability {
    /// Repository-relative path to the shelfware baseline.
    pub baseline: PathBuf,
}

impl Default for RuntimeReachability {
    fn default() -> Self {
        Self {
            baseline: crate::runtime_reachability::BASELINE.into(),
        }
    }
}

/// Repository-relative baseline locations for the production AST guards.
#[derive(Debug)]
pub struct ProductionAst {
    /// Per-file and per-rule loop findings.
    pub perf_baseline: PathBuf,
    /// Per-file floating-point findings in monetary modules.
    pub money_baseline: PathBuf,
    /// Domain enum variants without references.
    pub variant_baseline: PathBuf,
}

impl Default for ProductionAst {
    fn default() -> Self {
        Self {
            perf_baseline: crate::perf_antipatterns::BASELINE.into(),
            money_baseline: crate::no_float_money::BASELINE.into(),
            variant_baseline: crate::dead_enum_variants::BASELINE.into(),
        }
    }
}
