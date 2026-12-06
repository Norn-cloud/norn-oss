# Core boundaries and provenance

This test and CI crate checks the retained Cargo boundaries, deterministic core,
canonical-byte ownership, exact source enrollment and shipped-file provenance.
It is never a runtime dependency.

The crate is its own Cargo workspace: its `Cargo.toml` and `Cargo.lock` are
in this gated directory, outside the root workspace, so the root manifest and
lockfile never change what the trusted lane builds.

Run `cargo xtask` from the repository root: the alias names the guard's manifest by a
relative path.

`cargo test --locked --manifest-path crates/norn-skeleton-guard/Cargo.toml` runs the boundary and negative
provenance regressions. `cargo xtask ci provenance` checks the candidate;
`cargo xtask ci provenance --root PATH --distribution --base-root BASE` checks a
fully expanded distribution against trusted source facts. The provenance engine
is unchanged from the private cut's reviewed implementation.

[`md-doc-baseline.json`](md-doc-baseline.json) lists byte ceilings for every
Markdown path. Update a `shrink_only` entry to the new size when its file
shrinks. Remove the entry when deleting a file. `editable` files can change
within their fixed ceilings. CI rejects new paths and raised ceilings.

The hosted CI runs `scripts/ci/core.sh`. Fork code runs only on GitHub-hosted
runners without repository secrets. The trusted lane builds the base's checker,
reads candidate content as data, preserves core obligations and validates exact
source enrollment using the base's Python validator. Workflow and gate contract
changes require a reviewed base-policy change before updating those contracts.

## Production AST guards

The 31-guard suite includes three source checks available with `--no-cargo`.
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
