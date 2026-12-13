# norn-checker

Portable admission for typed IR, including artifact, ontology, policy and execution checks. See the [Rust API](src/lib.rs), [published diagnostic codes](conformance/diagnostic-codes) and [runnable status checks](../../docs/authoring/runnable/status.md).

## Replaying the constitution evidence

From the repository root, check the two recorded documents against the current
model, artifact closure and evidence pins.

```sh
cargo test --locked -p norn-checker --lib obligations::quint::driver::tests::recorded_guarantees_match_bound_results -- --exact
```

Require one passing test. This replay consumes saved backend reports. Even when
the generated model is unchanged, a change to an artifact in the challenge
requires a fresh backend run. Never edit a digest in a recorded document.

### Fresh bounded capture

The [one-create profile](../../verification/profiles/constitution-one-create.json)
covers 77 enabled input pairs for a pre-authorized actor starting from an empty
store. It excludes zero output, caller-supplied loss and permission checks.
The [driver](src/obligations/quint/driver.rs) needs an independently trusted
runner to execute Quint with Veil and supply result hashes. Installing model
tools alone does not provide that runner.

1. Build once with `cargo build --locked -p norn-checker --features native-proof-driver --bin norn-proof-quint`.
   Use the same binary and a fresh working directory throughout.
2. Extract `withLoss` and `withoutLoss` from the [constitution fixture](../norn-cell/tests/fixtures/constitution.json)
   as the original and mutant files. Assemble the base array in order from
   `registry/core/artifacts/core.units.json`, then `core.Process.interface.json`
   and `core.Conversion.interface.json` in `registry/packs/rea/artifacts`.
   Remove only whitespace outside strings. Preserve numeric tokens and key order.
3. Invoke `norn-proof-quint prepare ORIGINAL MUTANT BASE PROFILE WORK TOOL_ROOT`
   with JSON on stdin containing the runner's trusted `toolchain` digest map
   and empty `results` object. Require nine jobs on stdout. For each job,
   check the model hash and execute its invariant and step with the specified
   seed and one worker. Retain the report bytes at the job's result path.
4. Invoke `bind` with the same arguments and toolchain. Supply `results` keyed
   by job key with the prepared `challenge`, `modelSha` and independently
   measured SHA-256 of the fresh report as `resultSha`. Reject timeouts,
   missing jobs or changed inputs.
5. Require `acceptancePassed` and `staleRejected`. Each case has three eligible
   goals out of ten. Expect three discharged for the original, two for the
   mutant and three after restoration. Inspect the mutant counterexample.
   Only then copy the original and mutant `WORK/<case>-law-0.guarantees.json`
   files to `fixtures/demo/guarantees/constitution.<case>.guarantees.json`
   and rerun the replay above.

#### Local refresh helper

Run `scripts/dev/refresh-constitution-proofs RUNNER_DIR [TOOL_ROOT [OUT_DIR]]`
for the single trusted-runner flow. It verifies the runner script, sibling
`check-generated-quint.py`, and pinned Quint and Lean binaries against both
recorded documents, compacts inputs verbatim, builds `norn-proof-quint` once
with `RUSTUP_TOOLCHAIN=1.100.0` (`--locked`), runs into an empty work directory,
checks `acceptancePassed`, `staleRejected`, `10/3/3`, `10/3/2`, `10/3/3`, nine
models and a byte-identical restored document, and writes candidates only to a
fresh scratch `candidates/` directory (never overwriting tracked files or
editing pins). Inspect the printed mutant witness (`input_fine_g`,
`output_fine_g`, `loss_fine_g`), which can differ per run; update
[driver.rs](src/obligations/quint/driver.rs) by hand if it changes, copy the
pair into `fixtures/demo/guarantees/`, and rerun the replay test above. Check
controls offline with `scripts/dev/test-refresh-constitution-proofs`.
