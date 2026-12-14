import { currentProcess, spawnSync } from "../src/runtime-process.ts"
import { test } from "bun:test"
import assert from "node:assert/strict"
import { resolve } from "node:path"
import { canonicalJson } from "../src/canonical.ts"
import { statSync } from "../src/file-system.ts"
import { resolveNornBin } from "../src/native-compiler.ts"
import { TOOL_ROOT } from "../src/profile.ts"
import { Effect, checkOracle } from "./property.ts"
const ROOT = resolve(TOOL_ROOT, "../..")
const CASES = (["compile", "check", "profile"] as const).flatMap(command =>
  (["tools/norn-ts/fixtures/quickstart", "tools/norn-ts/fixtures/core", "scripts/demo/jewelry.source.ts"] as const).map(input => ({ command, input })))
const exec = (bin: string, args: readonly string[]) => spawnSync(bin, args, { cwd: ROOT, encoding: "utf8", maxBuffer: 16 * 1024 * 1024 })
const summarize = (command: "compile" | "check" | "profile", input: string, { status, stdout }: { readonly status: number | null; readonly stdout: string }) => {
  if (command === "compile") return { status, output: canonicalJson(JSON.parse(stdout)) }
  if (command === "check") {
    const doc = JSON.parse(stdout) as { readonly admitted: boolean; readonly receiptSha256: string | null; readonly diagnostics: ReadonlyArray<{ readonly code: string }> | { readonly diagnostics: ReadonlyArray<{ readonly code: string }> } }
    const list = "diagnostics" in doc.diagnostics ? doc.diagnostics.diagnostics : doc.diagnostics
    return { status, admitted: doc.admitted, receiptSha256: doc.receiptSha256, codes: list.map(d => d.code).sort() }
  }
  if (!statSync(resolve(ROOT, input)).isFile()) return { status, output: stdout }
  const rows = JSON.parse(stdout) as ReadonlyArray<{ readonly profile: string; readonly diagnostics: readonly unknown[]; readonly uses: readonly unknown[] }>
  return { status, reports: rows.map(({ profile, diagnostics, uses }) => ({ profile, diagnostics, uses })) }
}
test("the TS CLI matches the native norn CLI across compile, check and profile", () => Effect.runPromise(checkOracle(
  "each CLI subcommand agrees with native norn on status, artifacts, receipts and profile reports", CASES, {
    oracle: ({ command, input }) => Effect.sync(() => {
      if (command === "profile" && !statSync(resolve(ROOT, input)).isFile()) return summarize(command, input, { status: 1, stdout: "" })
      const args = command === "compile" ? ["compile", input, "--org", "org_demo", "--env", "dev"]
        : command === "check" ? ["check", "--source", input, "--org", "org_demo", "--env", "dev", "--json"] : ["profile", input]
      const res = exec(resolveNornBin(), args)
      if (command !== "check") assert.equal(res.status, 0, res.stderr || res.stdout)
      return summarize(command, input, res)
    }),
    subject: ({ command, input }) => Effect.sync(() =>
      summarize(command, input, exec(currentProcess().execPath, ["tools/norn-ts/src/cli.ts", command, input, "--org", "org_demo", "--env", "dev"]))),
  },
)), 120_000)
