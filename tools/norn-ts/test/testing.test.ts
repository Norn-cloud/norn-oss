import { test } from "bun:test"
import assert from "node:assert/strict"
import { tmpdir } from "node:os"
import { join } from "node:path"

import { chmodSync, existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "../src/file-system.ts"
import { currentProcess } from "../src/runtime-process.ts"
import { withSignedCell } from "../src/testing.ts"

function isAlive(pid: number): boolean {
  try {
    process.kill(pid, 0)
    return true
  } catch (error) {
    const code = error && typeof error === "object" && "code" in error ? error.code : undefined
    if (code === "ESRCH") return false
    if (code === "EPERM") return true
    throw error
  }
}

function forceKillIfAlive(pid: number): void {
  if (!Number.isInteger(pid) || pid <= 0) return
  try {
    process.kill(pid, "SIGKILL")
  } catch (error) {
    const code = error && typeof error === "object" && "code" in error ? error.code : undefined
    if (code !== "ESRCH") throw error
  }
}

function quoteShell(value: string): string {
  return `'${value.replaceAll("'", "'\\''")}'`
}

function createDummyExecutable(dir: string, name: string, source: string): string {
  const scriptPath = join(dir, `${name}.mjs`)
  const wrapperPath = join(dir, name)
  writeFileSync(scriptPath, source)
  writeFileSync(wrapperPath, `#!/bin/sh\nexec ${quoteShell(currentProcess().execPath)} ${quoteShell(scriptPath)} "$@"\n`)
  chmodSync(wrapperPath, 0o755)
  return wrapperPath
}

async function waitForFileContent(path: string, timeoutMs: number): Promise<string> {
  const deadline = Date.now() + timeoutMs
  while (Date.now() < deadline) {
    if (existsSync(path)) {
      const text = readFileSync(path, "utf8").trim()
      if (text.length > 0) return text
    }
    await Bun.sleep(10)
  }
  throw Error(`Timed out waiting for ${path}`)
}

test("withSignedCell terminates a SIGTERM-ignoring child on startup timeout without hanging", async () => {
  const dir = mkdtempSync(join(tmpdir(), "norn-testing-cell-"))
  const pidFile = join(dir, "child.pid")
  const sigtermFile = join(dir, "sigterm.log")
  const executable = createDummyExecutable(dir, "ignore-term", [
    'import { writeFileSync } from "node:fs"',
    `process.on("SIGTERM", () => { writeFileSync(${JSON.stringify(sigtermFile)}, "ignored\\n") })`,
    `writeFileSync(${JSON.stringify(pidFile)}, String(process.pid))`,
    "setInterval(() => {}, 60_000)",
  ].join("\n"))
  let childPid = 0
  try {
    const started = performance.now()
    await assert.rejects(
      withSignedCell(
        { project: dir, orgId: "org_test", environmentId: "env_test", executable, startupTimeoutMs: 400 },
        async () => { throw Error("use callback must not run after startup timeout") },
      ),
      /Test cell startup timed out after 400 ms/u,
    )
    const elapsed = performance.now() - started
    assert(elapsed < 10_000)
    assert(existsSync(pidFile))
    childPid = Number.parseInt(readFileSync(pidFile, "utf8").trim(), 10)
    assert(Number.isInteger(childPid) && childPid > 0)
    assert(existsSync(sigtermFile))
    assert.equal(readFileSync(sigtermFile, "utf8").trim(), "ignored")
    assert.equal(isAlive(childPid), false)
  } finally {
    forceKillIfAlive(childPid)
    rmSync(dir, { recursive: true, force: true })
  }
})

test("withSignedCell fails fast when the child exits before startup", async () => {
  const dir = mkdtempSync(join(tmpdir(), "norn-testing-cell-"))
  const executable = createDummyExecutable(dir, "ordinary-exit", [
    'process.stderr.write("ordinary exit diagnostic\\n")',
    "process.exit(1)",
  ].join("\n"))
  try {
    const started = performance.now()
    let failure: unknown
    try {
      await withSignedCell(
        { project: dir, orgId: "org_test", environmentId: "env_test", executable, startupTimeoutMs: 5_000 },
        async () => { throw Error("use callback must not run after early exit") },
      )
    } catch (error) {
      failure = error
    }
    const elapsed = performance.now() - started
    assert(failure instanceof Error)
    assert.match(failure.message, /Test cell exited before startup\./u)
    assert(failure.message.includes("ordinary exit diagnostic"))
    assert(elapsed < 4_500)
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
})

test("withSignedCell preserves healthy start, restart, and graceful SIGTERM shutdown", async () => {
  const dir = mkdtempSync(join(tmpdir(), "norn-testing-cell-"))
  const startsFile = join(dir, "starts.jsonl")
  const executable = createDummyExecutable(dir, "healthy-cell", [
    'import { appendFileSync, writeFileSync } from "node:fs"',
    'import { join } from "node:path"',
    'const install = process.argv.includes("--base")',
    'const port = install ? 41001 : 41002',
    `appendFileSync(${JSON.stringify(startsFile)}, JSON.stringify({ pid: process.pid, install }) + "\\n")`,
    `process.on("SIGTERM", () => { writeFileSync(join(${JSON.stringify(dir)}, "graceful-" + process.pid), "ok"); process.exit(0) })`,
    'process.stdout.write("norn serve listening on http://127.0.0.1:" + port + "\\n")',
    "setInterval(() => {}, 60_000)",
  ].join("\n"))
  const spawnedPids: number[] = []
  try {
    const readStarts = () => readFileSync(startsFile, "utf8")
      .trim()
      .split("\n")
      .filter(Boolean)
      .map(line => JSON.parse(line) as { readonly pid: number; readonly install: boolean })

    const result = await withSignedCell(
      { project: dir, orgId: "org_test", environmentId: "env_test", executable, startupTimeoutMs: 5_000 },
      async cell => {
        assert.equal(cell.baseUrl, "http://127.0.0.1:41001")
        assert(cell.authorization({ subject: "actor-1", role: "member" }).startsWith("Bearer "))
        const first = readStarts()[0]
        assert(first && first.install)
        spawnedPids.push(first.pid)
        await cell.restart()
        assert.equal(cell.baseUrl, "http://127.0.0.1:41002")
        const starts = readStarts()
        assert.equal(starts.length, 2)
        const second = starts[1]
        assert(second && !second.install)
        spawnedPids.push(second.pid)
        assert(existsSync(join(dir, `graceful-${first.pid}`)))
        assert.equal(isAlive(first.pid), false)
        assert.equal(isAlive(second.pid), true)
        return "healthy"
      },
    )
    assert.equal(result, "healthy")
    const secondPid = spawnedPids[1]
    assert(secondPid !== undefined)
    assert(existsSync(join(dir, `graceful-${secondPid}`)))
    assert.equal(isAlive(secondPid), false)
  } finally {
    for (const pid of spawnedPids) forceKillIfAlive(pid)
    rmSync(dir, { recursive: true, force: true })
  }
})

test("withSignedCell close cancels an in-flight restart and reaps a SIGTERM-ignoring child", async () => {
  const dir = mkdtempSync(join(tmpdir(), "norn-testing-cell-"))
  const restartPidFile = join(dir, "restart.pid")
  const restartSigtermFile = join(dir, "restart-sigterm.log")
  const executable = createDummyExecutable(dir, "restart-race", [
    'import { writeFileSync } from "node:fs"',
    'if (process.argv.includes("--base")) {',
    '  process.on("SIGTERM", () => process.exit(0))',
    '  process.stdout.write("norn serve listening on http://127.0.0.1:41003\\n")',
    "} else {",
    `  process.on("SIGTERM", () => { writeFileSync(${JSON.stringify(restartSigtermFile)}, "ignored\\n") })`,
    `  writeFileSync(${JSON.stringify(restartPidFile)}, String(process.pid))`,
    "}",
    "setInterval(() => {}, 60_000)",
  ].join("\n"))
  let restartPid = 0
  try {
    let restartOutcome: Promise<unknown> | undefined
    const started = performance.now()
    await withSignedCell(
      { project: dir, orgId: "org_test", environmentId: "env_test", executable, startupTimeoutMs: 10_000 },
      async cell => {
        restartOutcome = cell.restart().then(() => undefined, (error: unknown) => error)
        restartPid = Number.parseInt(await waitForFileContent(restartPidFile, 5_000), 10)
        assert(Number.isInteger(restartPid) && restartPid > 0)
        assert.equal(isAlive(restartPid), true)
      },
    )
    const elapsed = performance.now() - started
    assert(elapsed < 8_000)
    assert(restartOutcome !== undefined)
    const restartError = await restartOutcome
    assert(restartError instanceof Error)
    assert.match(restartError.message, /The test cell is closed/u)
    assert(existsSync(restartSigtermFile))
    assert.equal(readFileSync(restartSigtermFile, "utf8").trim(), "ignored")
    assert.equal(isAlive(restartPid), false)
  } finally {
    forceKillIfAlive(restartPid)
    rmSync(dir, { recursive: true, force: true })
  }
})
