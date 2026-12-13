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
    /// Proofs using Verus.
    Verus,
    /// Tests iterating over a case table.
    Table,
}

impl Paradigm {
    pub(crate) const ALL: [Self; 6] = [
        Self::Hegel,
        Self::Proptest,
        Self::ExpectTest,
        Self::Dpor,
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
    use hegel::{Database, HealthCheck, Hegel, Settings, generators as gs};

    const PARADIGMS: [(&str, Paradigm); 8] = [
        ("hegel", Paradigm::Hegel),
        ("proptest", Paradigm::Proptest),
        ("expect_test", Paradigm::ExpectTest),
        ("insta", Paradigm::ExpectTest),
        ("snapshot", Paradigm::ExpectTest),
        ("dpor", Paradigm::Dpor),
        ("verus", Paradigm::Verus),
        ("table", Paradigm::Table),
    ];
    const MODES: [(&str, TestMode); 3] = [
        ("advisory", TestMode::Advisory),
        ("ratchet", TestMode::Ratchet),
        ("deny", TestMode::Deny),
    ];

    #[test]
    fn load_returns_exactly_the_configs_the_model_accepts() {
        Hegel::new(|tc| {
            let (min_c, max_c, lo, hi) = tc.draw(hegel::tuples!(
                gs::integers::<usize>().max_value(30_000),
                gs::integers::<usize>().max_value(30_000),
                gs::integers::<usize>().max_value(30_000),
                gs::integers::<usize>().max_value(30_000)
            ));
            let (crap_i, nan, sim_i, deny) = tc.draw(hegel::tuples!(
                gs::integers::<i32>().min_value(-3).max_value(60),
                gs::booleans(),
                gs::integers::<u32>().max_value(120),
                gs::booleans()
            ));
            let (mode_i, unknown, place) = tc.draw(hegel::tuples!(
                gs::integers::<usize>().max_value(2),
                gs::booleans(),
                gs::integers::<u8>().max_value(3)
            ));
            let p_idx = tc.draw(gs::vecs(gs::integers::<usize>().max_value(PARADIGMS.len())).max_size(3));
            let crap_s = if nan { "nan".to_owned() } else { format!("{crap_i}.5") };
            let p_names: Vec<String> = p_idx
                .iter()
                .map(|i| format!("'{}'", PARADIGMS.get(*i).map_or("unknown", |p| p.0)))
                .collect();
            let cm = if deny { "deny" } else { "advisory" };
            let tm = MODES[mode_i].0;
            let bogus = if unknown { "bogus = 1\n" } else { "" };
            let text = format!(
                "[limits]\nmax_file_loc = {min_c}\nmax_crap = {crap_s}\n{bogus}\
                 [workspace_shape]\nmin_crate_loc = {min_c}\nmax_crate_loc = {max_c}\nloc_per_crate_band = [{lo}, {hi}]\n\
                 [clones]\nsimilarity_threshold = {sim_i}e-2\nmode = '{cm}'\n\
                 [tests]\nmode = '{tm}'\nallowed_paradigms = [{}]\n",
                p_names.join(", ")
            );
            let root = tempfile::tempdir().unwrap();
            let (other, def) = (root.path().join("other.toml"), root.path().join(CONFIG_FILE));
            match place {
                1 => std::fs::write(&def, &text).unwrap(),
                2 => {
                    std::fs::write(&other, &text).unwrap();
                    std::fs::write(&def, "[limits").unwrap();
                }
                _ => {}
            }
            let loaded = Config::load(root.path(), (place >= 2).then_some(other.as_path()));
            let p_ok: Option<Vec<Paradigm>> =
                p_idx.iter().map(|i| PARADIGMS.get(*i).map(|p| p.1)).collect();
            let valid = !unknown && min_c <= max_c && lo <= hi && !nan && crap_i >= 0 && sim_i <= 100 && p_ok.is_some();
            match place {
                0 => assert_eq!(loaded.unwrap().limits.max_file_loc, MAX_NON_TEST_LOC),
                3 => assert!(loaded.is_err()),
                _ => {
                    assert_eq!(loaded.is_ok(), valid);
                    if let (Ok(cfg), Some(want_p)) = (loaded, p_ok) {
                        assert_eq!(cfg.workspace_shape.loc_per_crate_band, [lo, hi]);
                        assert_eq!(cfg.tests.mode, MODES[mode_i].1);
                        assert_eq!(cfg.tests.allowed_paradigms, want_p);
                        assert_eq!(cfg.clones.mode == CloneMode::Deny, deny);
                    }
                }
            }
        })
        .settings(
            Settings::new()
                .test_cases(32)
                .database(Database::Disabled)
                .suppress_health_check([HealthCheck::TooSlow]),
        )
        .run();
    }
}
