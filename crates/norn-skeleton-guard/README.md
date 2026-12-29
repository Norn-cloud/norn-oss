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

## Source comments

`source-comments` runs in `norn-gate check`, `local` and `lint`. It lexes Rust
sources across the checkout, including tests, examples and the guard itself.
Rust doc attributes are reserved for executable doctests and inputs to CLI,
schema and binding generators. Put behavioral constraints in executable checks.
The scripts guard checks JavaScript, TypeScript, Python, Dockerfiles, Lean,
Spock and Quint. Run `bun tools/lint/api.mjs --write` after changing public
TypeScript declarations. The guard checks the generated references and hover
text against the current exports and fields.
Quoted text and raw strings remain data. The production AST guard checks
floating-point types in monetary modules without inline overrides.

## Style baseline

Four guards compare the tree with [style-baseline.json](style-baseline.json).
The match is exact: an unlisted finding fails, and a listed finding that is gone
must leave the file. `baseline-shrink-only` compares the file with the base
commit.

| Guard | What it refuses |
| --- | --- |
| `no-new-python` | A new Python file, or a new script with a Python shebang |
| `no-new-rust-suppressions` | A new `allow` or `expect` of a safety lint, or of a group that contains one |
| `no-new-rust-example-tests` | A new test that never calls a property, oracle or DPOR runner, and any snapshot test crate in a lockfile |
| `no-new-syn-security-matchers` | A new syntax visitor in this crate, or a new check or module, inline or in a file, in the frozen wiring and soundness guards |

Listed tests and suppressions can move between files. The set of test names and
the total per lint cannot grow. Python files and matchers are fixed to their
path. The test guard recognizes runners by name (`Hegel::new`,
`#[hegel::test]`, `assert_hegel`, `check_property`, `check_oracle`,
`DporExplorer`), and only in the test's own body: a call in a nested item does not
count. It does not judge the strength of the property. This crate's own
tests are exempt.

For TypeScript, `tools/norn-ts/test-policy.ts` requires `checkProperty`,
`checkOracle` or `checkContract` in every test under `tools/norn-ts` and
`packages`, and `scripts/ci/effect-boundaries.ts` applies the Effect lint. Both
use exact, shrinking lists in `scripts/ci`.
