import { afterEach, expect, test } from "bun:test"
import { existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { ownedProcess, ownedScratch } from "../../../tools/norn-ts/src/owned-process.ts"

const linux = process.platform === "linux"
const roots: string[] = []
const owners: Array<{ kill: (signal: "SIGKILL") => void }> = []
afterEach(() => {
  for (const owner of owners.splice(0)) owner.kill("SIGKILL")
  for (const root of roots.splice(0)) rmSync(root, { recursive: true, force: true })
})

function scratchRoot() {
  const root = mkdtempSync(join(tmpdir(), "owned-process-test-"))
  roots.push(root)
  return root
}

function naming(text: string) {
  return readdirSync("/proc").filter(name => /^\d+$/.test(name)).filter(pid => {
    try { return readFileSync("/proc/" + pid + "/cmdline", "utf8").includes(text) } catch { return false }
  })
}

const listening = (base: string) => fetch(base, { signal: AbortSignal.timeout(2000) }).then(() => true, () => false)

async function until(check: () => Promise<boolean> | boolean) {
  const deadline = Date.now() + 15000
  while (!await check()) {
    if (Date.now() > deadline) return false
    await Bun.sleep(50)
  }
  return true
}

async function hold(root: string, run: "test" | "script" = "script") {
  const file = join(import.meta.dir, "cell-owner.ts")
  const owner = Bun.spawn([process.execPath, ...(run === "test" ? ["test", file] : [file])], {
    env: { ...process.env, OWNER_ROOT: root, OWNER_RUN: run }, stdin: "ignore", stdout: "pipe", stderr: "pipe",
  })
  owners.push(owner)
  let output = ""
  for await (const chunk of owner.stdout) {
    output += new TextDecoder().decode(chunk)
    const found = /holding (\{.*\})\n/.exec(output)
    if (found) return { process: owner, ...JSON.parse(found[1]!) as { folder: string; base: string; owner: number; supervisor: number } }
  }
  throw Error("The owner ended before it held a cell. " + output + await new Response(owner.stderr).text())
}

const gone = async (held: Awaited<ReturnType<typeof hold>>) =>
  await until(() => naming(held.folder).length === 0) && !await listening(held.base)

for (const signal of ["SIGKILL", "SIGTERM", "SIGINT"] as const)
  test.skipIf(!linux)("no server is left when its owner ends with " + signal, async () => {
    const held = await hold(scratchRoot())
    expect(naming(held.folder).length).toBeGreaterThan(0)
    expect(await listening(held.base)).toBe(true)
    process.kill(held.owner, signal)
    await held.process.exited
    expect(await gone(held)).toBe(true)
    expect(await until(() => !existsSync("/proc/" + held.supervisor))).toBe(true)
  }, 60000)

test.skipIf(!linux)("no server is left when a test run times out", async () => {
  const held = await hold(scratchRoot(), "test")
  expect(await held.process.exited).not.toBe(0)
  expect(await gone(held)).toBe(true)
}, 60000)

test.skipIf(!linux)("the server ends when only its supervisor is killed", async () => {
  const held = await hold(scratchRoot())
  process.kill(held.supervisor, "SIGKILL")
  expect(await until(async () => !await listening(held.base))).toBe(true)
  expect(existsSync("/proc/" + held.owner)).toBe(true)
}, 60000)

test.skipIf(!linux)("the next run clears folders of ended owners and keeps the rest", async () => {
  const root = scratchRoot()
  const dead = await hold(root), live = await hold(root)
  mkdirSync(join(root, "cell-owner-notes"))
  process.kill(dead.owner, "SIGKILL")
  await dead.process.exited
  expect(await gone(dead)).toBe(true)
  expect(existsSync(dead.folder)).toBe(true)
  const mine = ownedScratch(join(root, "cell-owner-"))
  expect(readdirSync(root).map(name => join(root, name)).sort()).toEqual([live.folder, join(root, "cell-owner-notes"), mine].sort())
  expect(await listening(live.base)).toBe(true)
}, 60000)

test("a stopped server ends in order and reports its exit", async () => {
  const child = ownedProcess([process.execPath, "-e", "process.on('SIGTERM', () => { console.log('closed'); process.exit(7) }); console.log('ready'); setInterval(() => {}, 1000)"])
  let output = ""
  for await (const chunk of child.stdout) {
    output += new TextDecoder().decode(chunk)
    if (output === "ready\n") child.kill()
  }
  expect(output).toBe("ready\nclosed\n")
  expect(await child.exited).toBe(7)
})
