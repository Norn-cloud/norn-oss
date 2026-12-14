# Native vs WASM receipt parity

This path checks that `norn-ts` (WASM checker) and native `norn` admit the same artifact
with an identical canonical receipt digest. For day-to-day local authoring, prefer
`norn check --source` directly (see [QUICK_START.md](../../../QUICK_START.md)).

Build `norn` (`cargo build --locked -p norn-cli`), the checker WASM
(`bun crates/norn-checker-wasm/scripts/build-pkg.ts`), and install `tools/norn-ts`
(`bun install --frozen-lockfile`) using the pinned toolchain in
[QUICK_START.md](../../../QUICK_START.md) (Rust 1.100.0, Bun 1.4.5, `wasm-bindgen-cli` 0.2.129).

Set `NORN_BIN` to the absolute path of `target/debug/norn`, `NORN_CHECKER_WASM_PKG` to
the absolute path of `target/norn-checker-wasm/pkg` (following `CARGO_TARGET_DIR` if set),
and `NORN_DOC_TMP` to an empty temporary directory you own. From the repository root, run
the four commands in [`runnable-docs.test.ts`](../../../tools/norn-ts/test/runnable-docs.test.ts).

The [Task source](../../../tools/norn-ts/fixtures/quickstart/task.ts) imports `Schema`
from `effect` and `Norn` from `@norn/authoring`. Compilation reads its syntax without
running application code. Both reports must admit the same artifact and return the same
canonical receipt SHA-256. Changing a definition requires checking it again.

The [release registry](../../../crates/norn-skeleton-guard/src/release.rs) lists
executable release evidence and remaining gaps. See the [authoring handbook](../agent-handbook.md)
for `@norn/authoring/v2` (typed Core) and `@norn/authoring` syntax.
