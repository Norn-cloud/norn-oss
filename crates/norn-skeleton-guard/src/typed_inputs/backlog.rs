#[rustfmt::skip]
pub(super) const READS: &[(&str, &str)] = &[
    ("crates/norn-skeleton-guard/src/baseline_shrink.rs", "../../../LAWS.toml"),
    ("crates/norn-skeleton-guard/src/ci/size_budget.rs", "crates/norn-skeleton-guard/size-budgets.toml"),
    ("crates/norn-skeleton-guard/src/config.rs", "norn-guard.toml"),
    ("crates/norn-skeleton-guard/src/config.rs", "other.toml"),
    ("crates/norn-skeleton-guard/src/datalog_laws.rs", "../../../LAWS.toml"),
    ("crates/norn-skeleton-guard/src/datalog_wiring.rs", "../../../LAWS.toml"),
    ("crates/norn-skeleton-guard/src/laws.rs", "LAWS.toml"),
    ("crates/norn-skeleton-guard/src/soundness_guards.rs", "verification/kernel-l1/version-contract.toml"),
    ("crates/norn-skeleton-guard/src/workspace_files.rs", "crates/norn-skeleton-guard/non-toml-allowlist.toml"),
    ("crates/norn-skeleton-guard/src/workspace_files.rs", "docs/repo-settings.toml"),
    ("crates/norn-skeleton-guard/src/workspace_files.rs", "registry/packs/projection.toml"),
    ("crates/norn-skeleton-guard/src/workspace_files.rs", "registry/standards/coverage.toml"),
    ("crates/norn-skeleton-guard/src/workspace_files.rs", "verification/ordered-fold-v1/contract.toml"),
    ("crates/norn-skeleton-guard/src/workspace_files.rs", "verification/ordered-fold-v1/partition-reads.toml"),
    ("tools/norn-ts/src/init.ts", "templates/starter/AGENTS.md"),
];
