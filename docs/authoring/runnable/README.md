# Native vs WASM receipt parity

This path checks that `norn-ts` (WASM checker) and native `norn` admit the same artifact
with an identical canonical receipt digest. For day-to-day local authoring, prefer
`norn check --source` directly (see [QUICK_START.md](../../../QUICK_START.md)).

Use the [pinned toolchain](../../../QUICK_START.md) (`RUSTUP_TOOLCHAIN=1.100.0`, Bun 1.4.5,
`wasm-bindgen-cli` 0.2.129). From the repository root, run

```bash
(cd tools/norn-ts && bun install --frozen-lockfile)
cargo build --locked -p norn-cli
bun crates/norn-checker-wasm/scripts/build-pkg.ts
target_dir=$(cd "${CARGO_TARGET_DIR:-target}" && pwd)
export NORN_BIN="$target_dir/debug/norn"
export NORN_CHECKER_WASM_PKG="$target_dir/norn-checker-wasm/pkg"
```

Set `NORN_DOC_TMP` to an empty temporary directory you own. From the repository root, run
the four commands in [`runnable-docs.test.ts`](../../../tools/norn-ts/test/runnable-docs.test.ts)
(which checks the `@norn/authoring` v1 quickstart fixture `tools/norn-ts/fixtures/quickstart/task.ts` for native/WASM receipt parity).

Compilation reads module syntax without running application code. Both native and WASM
reports must admit the same artifact and return the same canonical receipt SHA-256.
Changing a definition requires checking it again.

The [release registry](../../../crates/norn-skeleton-guard/src/release.rs) lists
executable release evidence and remaining gaps. See the [authoring handbook](../agent-handbook.md)
for `@norn/authoring/v2` (typed Core: `RuleIR v3`, `ActionContract v2`, `EntityIR v2`).
