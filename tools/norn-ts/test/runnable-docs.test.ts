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
const statusTest = native && wasm && process.env.NORN_SKIP_RUNNABLE_STATUS !== "1" ? test : test.skip

releaseTest("the runnable guide executes and native/WASM admission receipts agree", () => {
  const scratch = mkdtempSync(join(tmpdir(), "norn-docs-"))
  try {
    const guide = readFileSync(join(root, "docs/authoring/runnable/README.md"), "utf8")
    const blocks = [...guide.matchAll(/```sh runnable\n([\s\S]*?)```/g)]
    expect(blocks).toHaveLength(1)
    for (const block of blocks) {
      const run = spawnSync("bash", ["-euo", "pipefail", "-c", block[1]!], {cwd: root, env: {...process.env, NORN_DOC_TMP: scratch}, encoding: "utf8", timeout: 60_000})
      expect(run.error).toBeUndefined()
      if (run.status !== 0) throw new Error(run.stderr + run.stdout)
    }
    const reports = ["wasm", "native"].map((name) => JSON.parse(readFileSync(join(scratch, `${name}-report.json`), "utf8")))
    for (const report of reports) {
      expect(report.admitted).toBe(true)
      expect(report.receipt).not.toBeNull()
      expect(report.receiptSha256).toMatch(/^[a-f0-9]{64}$/)
    }
    expect(reports[0].receiptSha256).toBe(reports[1].receiptSha256)
  } finally { rmSync(scratch, {recursive: true, force: true}) }
}, 90_000)

statusTest("each core status row executes one named release test", () => {
  const run = spawnSync("cargo", ["run", "--locked", "--release", "--manifest-path", "crates/norn-skeleton-guard/Cargo.toml", "--target-dir", "crates/norn-skeleton-guard/target", "--bin", "norn-guard", "--", "runnable-status"], {
    cwd: root, encoding: "utf8", timeout: 12 * 600_000, maxBuffer: 64 * 1024 * 1024,
  })
  expect(run.error).toBeUndefined()
  if (run.status !== 0) throw new Error(run.stderr + run.stdout)
}, 12 * 600_000 + 60_000)
