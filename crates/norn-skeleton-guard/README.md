# Workspace checks

`norn-gate` checks crate boundaries, production source, repository policy, locks,
name-gate, Verus proofs, Spock specs, and cargo checks. It has its own Cargo
workspace and lockfile. Use `RUSTUP_TOOLCHAIN=1.100.0`.

From the repository root, run:

```sh
cargo install --locked --path crates/norn-skeleton-guard --bin norn-gate
norn-gate check
cargo test --locked --manifest-path crates/norn-skeleton-guard/Cargo.toml
bun scripts/ci/guard-suite.ts --replay
```

`norn-gate check` is the single CI-confidence command (guards, locks, name-gate,
Verus, Spock, and cargo; pass `--no-proofs` or `--no-cargo` to opt out). Use
`norn-gate check --base REF` to compare against the integration base and
`norn-gate report --tests` for clones, complexity, and test structure.

## Production AST guards

The following source checks run with `--no-cargo`.
Test and Kani configurations and files under `tests/`, `benches/`, and
`examples/` are outside their scope.

- `perf-antipatterns` detects repeated linear scans, heavyweight calls, and
  SQL calls in loops and common iterator callbacks. For a justified exception,
  use `// norn-guard: allow-perf-antipattern` or the narrower
  `// norn-guard: allow-loop-sql` on the finding's line or the preceding line.
- `no-float-money` detects floating-point types and casts in monetary modules.
  Use `// norn-guard: allow-float` on the finding's line or the preceding line
  for a justified non-monetary value.
- `dead-enum-variants` checks domain enums in `norn-kernel`, `norn-cell`, and
  `norn-cell-do` for source references outside the enum declaration. A serde
  derive alone does not count as a reference.

Append the reason to a suppression comment.

## Typed inputs and test evidence

`typed-inputs` parses Rust, TypeScript, Python and shell reads of Markdown and
TOML files. `tool-toml-only` admits only TOML that a tool requires. Move other
data into typed code and delete its entry from `src/typed_inputs/`.

Run `norn-gate check --only quality --no-proofs --no-cargo --verbose` for
unclassified test counts per package. Every unclassified test fails.
`hegel-only-properties` rejects proptest and quickcheck dependencies.

Attributed Rust tests recognize Hegel, property runners, Verus, Spock,
`norn-datalog`, and guard helpers. Use `assert_oracle` or `check_differential`
for independent-oracle comparisons. PR CI runs Verus proofs, Spock specs, and
fast deterministic checks; nightly and pre-release runs cover `insta` snapshots,
Hegel PBT, and VOPR/DPOR/model simulation. TypeScript `test`/`it` bodies must
call `checkProperty`, `checkOracle` or `checkContract` from
`tools/norn-ts/test/property.ts`.
