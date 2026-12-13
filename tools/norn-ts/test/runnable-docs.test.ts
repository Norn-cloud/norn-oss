import { spawnSync } from "../src/runtime-process.ts"
import assert from "node:assert/strict"
import { environment } from "../src/environment.ts"
import { test } from "bun:test"
import { mkdtempSync, readFileSync, rmSync } from "../src/file-system.ts"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { TOOL_ROOT } from "../src/profile.ts"
import { Effect, checkContract } from "./property.ts"

const settings = environment("CI", "NORN_BIN", "NORN_CHECKER_WASM_PKG", "NORN_DOC_TMP", "NORN_SKIP_RUNNABLE_STATUS", "HOME", "PATH", "TMPDIR", "LD_LIBRARY_PATH", "RUSTUP_TOOLCHAIN", "CARGO_HOME", "CARGO_TARGET_DIR")
const root = join(TOOL_ROOT, "../..")
const native = settings.NORN_BIN
const wasm = settings.NORN_CHECKER_WASM_PKG
if (settings.CI && (!native || !wasm)) assert.fail("runnable docs require NORN_BIN and NORN_CHECKER_WASM_PKG")
const releaseTest = native && wasm ? test : test.skip
const RUNNABLE = `bun tools/norn-ts/src/cli.ts check tools/norn-ts/fixtures/quickstart --org example --env local > "$NORN_DOC_TMP/wasm-report.json"
bun tools/norn-ts/src/cli.ts compile tools/norn-ts/fixtures/quickstart --org example --env local --out "$NORN_DOC_TMP/task.json"
printf '{}\\n' > "$NORN_DOC_TMP/context.json"
"$NORN_BIN" check --artifacts "$NORN_DOC_TMP/task.json" --context "$NORN_DOC_TMP/context.json" --json > "$NORN_DOC_TMP/native-report.json"
`

type Report = { readonly admitted: boolean; readonly receipt: unknown; readonly receiptSha256: string | null }

releaseTest("every runnable guide block admits with equal native and WASM receipts", () => Effect.runPromise(checkContract(
  "the WASM checker receipt is the native checker receipt for each runnable block",
  [RUNNABLE],
  block => Effect.acquireUseRelease(
    Effect.sync(() => mkdtempSync(join(tmpdir(), "norn-docs-"))),
    scratch => Effect.sync(() => {
      const run = spawnSync("bash", ["-euo", "pipefail", "-c", block], { cwd: root, env: { ...settings, NORN_DOC_TMP: scratch }, encoding: "utf8", timeout: 60_000 })
      if (run.error || run.status !== 0) assert.fail(String(run.error ?? "") + run.stderr + run.stdout)
      return ["wasm", "native"].map(name => JSON.parse(readFileSync(join(scratch, `${name}-report.json`), "utf8")) as Report)
    }),
    scratch => Effect.sync(() => rmSync(scratch, { recursive: true, force: true })),
  ),
  (_block, [web, cli]) => Effect.sync(() => {
    for (const report of [web!, cli!]) {
      assert.equal(report.admitted, true)
      assert.notEqual(report.receipt, null)
      assert.match(report.receiptSha256 ?? "", /^[a-f0-9]{64}$/)
    }
    assert.equal(web!.receiptSha256, cli!.receiptSha256)
  }),
)), 90_000)
