import { expect, test } from "bun:test"
import { spawnSync } from "node:child_process"
import { mkdtempSync, readFileSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { TOOL_ROOT } from "../src/profile.ts"

const root = join(TOOL_ROOT, "../..")
const native = process.env.NORN_BIN
const wasm = process.env.NORN_CHECKER_WASM_PKG
if (process.env.CI && (!native || !wasm)) throw new Error("runnable docs require NORN_BIN and NORN_CHECKER_WASM_PKG")
const releaseTest = native && wasm ? test : test.skip
const RUNNABLE = `bun tools/norn-ts/src/cli.ts check tools/norn-ts/fixtures/quickstart --org example --env local > "$NORN_DOC_TMP/wasm-report.json"
bun tools/norn-ts/src/cli.ts compile tools/norn-ts/fixtures/quickstart --org example --env local --out "$NORN_DOC_TMP/task.json"
printf '{}\\n' > "$NORN_DOC_TMP/context.json"
"$NORN_BIN" check --artifacts "$NORN_DOC_TMP/task.json" --context "$NORN_DOC_TMP/context.json" --json > "$NORN_DOC_TMP/native-report.json"
`

releaseTest("the runnable guide executes and native/WASM admission receipts agree", () => {
  const scratch = mkdtempSync(join(tmpdir(), "norn-docs-"))
  try {
    const run = spawnSync("bash", ["-euo", "pipefail", "-c", RUNNABLE], {cwd: root, env: {...process.env, NORN_DOC_TMP: scratch}, encoding: "utf8", timeout: 60_000})
    expect(run.error).toBeUndefined()
    if (run.status !== 0) throw new Error(run.stderr + run.stdout)
    const reports = ["wasm", "native"].map((name) => JSON.parse(readFileSync(join(scratch, `${name}-report.json`), "utf8")))
    for (const report of reports) {
      expect(report.admitted).toBe(true)
      expect(report.receipt).not.toBeNull()
      expect(report.receiptSha256).toMatch(/^[a-f0-9]{64}$/)
    }
    expect(reports[0].receiptSha256).toBe(reports[1].receiptSha256)
  } finally { rmSync(scratch, {recursive: true, force: true}) }
}, 90_000)
