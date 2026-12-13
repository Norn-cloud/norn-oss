# Workspace checks

`norn-gate` checks crate boundaries, production source, repository policy and
shrink-only baselines. It has its own Cargo workspace and lockfile.

From the repository root, run

```sh
cargo install --locked --path crates/norn-skeleton-guard --bin norn-gate
norn-gate check --no-cargo
cargo test --locked --manifest-path crates/norn-skeleton-guard/Cargo.toml
bash scripts/ci/guard-suite.sh --replay
```

The fast path checks declared edges. Run `norn-gate check` with Cargo to
resolve the dependency graph and check vendored source paths. Use
`norn-gate check --base REF` for comparisons with the integration base.
`norn-gate report --tests` reports clones, complexity and test structure.

[`md-doc-baseline.json`](md-doc-baseline.json) lists byte ceilings for every
Markdown path. Update a `shrink_only` entry to the new size when its file
shrinks. Remove the entry when deleting a file. `editable` files can change
within their fixed ceilings. CI rejects new paths and raised ceilings.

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

Append the reason to a suppression comment. Each guard measures existing
findings against a shrink-only baseline. Remove entries or lower counts as
the underlying findings are resolved.

## Typed inputs and test evidence

The `toml-first` check reports `typed-inputs` for Markdown and non-manifest
TOML reads. Move structured inputs to typed code and delete their entries
from `src/typed_inputs/backlog.rs`. Generate the release page with
`norn-gate runnable-status --write`.

Run `norn-gate check --only quality --no-cargo --base REF --verbose` for
base and current example counts per package. The base supplies the ceiling.
A new file, module, name or additional occurrence needs evidence even when
another example disappears. Tables and loops alone receive no credit.

Rust tests inside `proptest!` are properties. For attributed tests the guard
recognizes calls to Hegel, property runners, Stateright searches, Verus,
Spock, datafox and guard helpers. Use `assert_oracle` or `check_differential`
for helpers comparing independent implementations. Reserve insta
`assert_*snapshot!` for results with no other possible check. TypeScript
`test` and `it` bodies can call `fc.property`, `fc.asyncProperty`, `hegel`,
`assertOracle`, `checkDifferential`, `datafox` or `assertLint`.
These structural checks cannot prove what a helper does.
