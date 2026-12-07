//! Configuration shared by the check and report commands.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::loc_cap::MAX_NON_TEST_LOC;

/// The optional configuration file in the workspace root.
pub const CONFIG_FILE: &str = "norn-guard.toml";

/// Guard settings with defaults for omitted sections and keys.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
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
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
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
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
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
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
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

/// Enforcement policy for tests outside the allowed paradigms.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TestMode {
    /// Report findings without failing.
    #[default]
    Advisory,
    /// Fail if a file adds findings relative to the selected Git base.
    Ratchet,
    /// Fail if any test lacks an allowed paradigm.
    Deny,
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
    #[serde(alias = "insta", alias = "snapshot")]
    ExpectTest,
    /// Dynamic partial-order reduction tests.
    Dpor,
    /// Model-checking tests using Stateright.
    Stateright,
    /// Proofs using Verus.
    Verus,
    /// Tests iterating over a case table.
    Table,
}

impl Paradigm {
    pub(crate) const ALL: [Self; 7] = [
        Self::Hegel,
        Self::Proptest,
        Self::ExpectTest,
        Self::Dpor,
        Self::Stateright,
        Self::Verus,
        Self::Table,
    ];
}

/// Structured test audit settings.
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Tests {
    /// Markers that qualify a test as structured.
    pub allowed_paradigms: Vec<Paradigm>,
    /// Enforcement policy for tests without an allowed marker.
    pub mode: TestMode,
}

impl Default for Tests {
    fn default() -> Self {
        Self {
            allowed_paradigms: Paradigm::ALL.to_vec(),
            mode: TestMode::Advisory,
        }
    }
}

/// Settings for the mandatory script hygiene guard.
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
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
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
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
#[derive(Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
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

impl Config {
    /// Load the explicit path or the optional workspace configuration.
    pub fn load(root: &Path, explicit: Option<&Path>) -> Result<Self, String> {
        let default_path = root.join(CONFIG_FILE);
        let path = explicit.unwrap_or(&default_path);
        match std::fs::read_to_string(path) {
            Ok(text) => Self::parse(&text).map_err(|err| format!("{}: {err}", path.display())),
            Err(err) if err.kind() == ErrorKind::NotFound && explicit.is_none() => {
                Ok(Self::default())
            }
            Err(err) => Err(format!("read {}: {err}", path.display())),
        }
    }

    fn parse(text: &str) -> Result<Self, String> {
        let config: Self = toml::from_str(text).map_err(|err| err.to_string())?;
        let shape = &config.workspace_shape;
        let [lower, upper] = shape.loc_per_crate_band;
        if shape.min_crate_loc > shape.max_crate_loc || lower > upper {
            return Err("workspace shape minimums must be at most their maximums".into());
        }
        if !config.limits.max_crap.is_finite() || config.limits.max_crap < 0.0 {
            return Err("limits.max_crap must be finite and non-negative".into());
        }
        if !(0.0..=1.0).contains(&config.clones.similarity_threshold) {
            return Err("clones.similarity_threshold must be between 0 and 1".into());
        }
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Paradigm::{ExpectTest, Proptest, Stateright, Table};

    #[test]
    fn missing_config_defaults_and_explicit_path_wins() -> Result<(), Box<dyn std::error::Error>> {
        let root = tempfile::tempdir()?;
        let defaults = Config::load(root.path(), None)?;
        assert_eq!(defaults.limits.max_file_loc, 1000);
        assert_eq!(defaults.limits.max_fn_loc, 100);
        assert_eq!(defaults.limits.max_fn_complexity, 15);
        assert!((defaults.limits.max_crap - 30.0).abs() < f64::EPSILON);
        assert!(!defaults.limits.allow_non_doc_comments);
        assert_eq!(defaults.workspace_shape.min_crate_loc, 500);
        assert_eq!(defaults.workspace_shape.max_crate_loc, 25_000);
        assert_eq!(defaults.workspace_shape.loc_per_crate_band, [2000, 20_000]);
        assert_eq!(defaults.clones.min_tokens, 50);
        assert_eq!(defaults.clones.min_lines, 5);
        assert!((defaults.clones.similarity_threshold - 0.85).abs() < f64::EPSILON);
        assert!(defaults.clones.cross_file);
        assert_eq!(defaults.clones.mode, CloneMode::Advisory);
        assert_eq!(defaults.tests.mode, TestMode::Advisory);
        assert_eq!(defaults.tests.allowed_paradigms, Paradigm::ALL);
        let other = root.path().join("other.toml");
        assert!(Config::load(root.path(), Some(&other)).is_err());
        std::fs::write(root.path().join(CONFIG_FILE), "[limits]\nmax_file_loc = 2")?;
        std::fs::write(
            &other,
            "[clones]\nmode = 'deny'\n[tests]\nmode = 'ratchet'\nallowed_paradigms = ['table', 'proptest', 'stateright', 'expect_test', 'insta']",
        )?;
        assert_eq!(Config::load(root.path(), None)?.limits.max_file_loc, 2);
        let explicit = Config::load(root.path(), Some(&other))?;
        assert_eq!(explicit.limits.max_file_loc, 1000);
        assert_eq!(explicit.clones.mode, CloneMode::Deny);
        assert_eq!(explicit.tests.mode, TestMode::Ratchet);
        assert_eq!(
            explicit.tests.allowed_paradigms,
            [Table, Proptest, Stateright, ExpectTest, ExpectTest]
        );
        Ok(())
    }

    #[test]
    fn invalid_config_fails() {
        for text in [
            "[limits]\nmax_crap = nan",
            "[clones]\nsimilarity_threshold = 1.1",
            "[workspace_shape]\nloc_per_crate_band = [2, 1]",
            "[limits]\nmax_fn_lines = 20",
            "[tests]\nallowed_paradigms = ['unknown']",
        ] {
            assert!(Config::parse(text).is_err(), "{text}");
        }
    }
}
