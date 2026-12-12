# NornStyle

[NORN_STYLE.toml](NORN_STYLE.toml) defines the required guard inventory, Rust toolchain, edition, formatting, release settings and minimum test enforcement. Its `sources` table points to lint floors, behavioral and Datalog laws, size budgets, test policy, proof modules and documentation ceilings. Edit the owning data file to change a rule.

Run `norn-gate check --only norn-style --no-cargo` to check the contract against the workspace. Run `norn-gate check --no-cargo --base oss/main` for the other local guards and the comparison against the base. The report identifies checks that need Cargo metadata.

CI runs the Cargo-backed guard suite and checks the toolchain pins. The test audit rejects growth in disallowed tests under `ratchet` and every disallowed test under `deny`. A test marker classifies the method used. Proof execution is a separate step. Size budgets cover fixture directories and built artifacts present in the checking job.

For TypeScript, run `bun tools/norn-ts/test-policy.ts oss/main` after installing authoring dependencies. The style guard requires this uncached CI task. It compares test names and multiplicity per file in authoring and the SDK against the Git base. New Bun tests must exercise multiple inputs through a case table or a generated property. Snapshot matchers fail in changed files. Use assertions inside the property or table. Existing single examples can remain under their current names. This is a structural check of syntax, not a proof of coverage.

The style guard reuses the workspace scan for Rust lints under `crates/`. Similar names remain advisory. Function length has its own guard. The admission and fork tests in `LAWS.toml` run in the native cell suite. The canary replays a simulated fault and rollback. Verus checks selected proof modules separately.

The isolated migration and mutation exercise in `scripts/ci/guard-suite.sh --admission` requires a prebuilt migration filter and a network namespace. The offline diagnostic review in `benchmarks/diagnostic-guidance` is advisory. Neither runs as part of the default style check.

The planned `norn-vopr` fault-injection runner remains outside the enforced standard.
