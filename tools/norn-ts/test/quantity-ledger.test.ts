import { Database } from "bun:sqlite"
import { test } from "bun:test"
import assert from "node:assert/strict"
import { spawn, spawnSync } from "node:child_process"
import { once } from "node:events"
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { createInterface } from "node:readline"
import { TOOL_ROOT } from "../src/profile.ts"

const nornBin = process.env.NORN_BIN
if (process.env.CI && !nornBin) throw new Error("quantity ledger test requires NORN_BIN")

test.each([1, 10, 99])("restore conserves a %i unit transfer across retries and rejected writes", async amount => {
  if (!nornBin) return
  const root = mkdtempSync(join(tmpdir(), "norn-quantity-"))
  const fixtures = join(TOOL_ROOT, "../../verification")
  const source = readFileSync(join(fixtures, "quantity-ledger/book.ts"), "utf8")
  const ontology = JSON.parse(readFileSync(join(fixtures, "ontology/packs/quantity-units-v0/pack.json"), "utf8"))
  const token = crypto.randomUUID()
  const env = { ...process.env, NORN_DEV_TOKEN: token }
  const database = join(root, "cell.sqlite")
  const app = join(root, "book.ts")
  const base = join(root, "units.json")
  writeFileSync(base, JSON.stringify({ ...ontology, lifecycle: "active" }))
  const args = (db: string) => ["dev", "--org", "org_demo", "--env", "dev", "--bind", "127.0.0.1:0",
    "--db", db, "--base", base, "--source", app]

  function state(db: string): Record<string, unknown[]> {
    if (!existsSync(db)) return {}
    const conn = new Database(db, { readonly: true })
    try {
      const tables = conn.query<{name: string}, []>("SELECT name FROM sqlite_schema WHERE type='table' ORDER BY name").all()
      return Object.fromEntries(tables.map(({ name }) => [name, conn.query('SELECT * FROM "' + name.replaceAll('"', '""') + '"').all()]))
    } finally { conn.close(false) }
  }
  async function serve(db: string, run: (url: string) => Promise<void>) {
    const child = spawn(nornBin!, args(db), { env, stdio: ["ignore", "pipe", "pipe"] })
    const stopped = once(child, "exit")
    let detail = ""
    child.stdout.on("data", chunk => { detail += chunk })
    try {
      for await (const line of createInterface({ input: child.stderr })) {
        const url = /^norn dev listening on (http:\/\/\S+)/.exec(line)?.[1]
        if (url) { await run(url); return }
        detail += line
      }
      throw new Error(detail)
    } finally { child.kill(); await stopped }
  }
  async function post(url: string, key: string, id: string, amount: string, version: number) {
    const versions = ["source", "stock"].flatMap(account => ["grams", "items"].map(unit => ({account, unit, layer: "posted", version})))
    const response = await fetch(url + "/v1/actions/inventory.transfer:call?orgId=org_demo&environmentId=dev", {
      method: "POST", headers: { "content-type": "application/json", "X-Norn-Dev-Token": token, "X-Norn-Actor": "tester", "X-Norn-Roles": "admin" },
      body: JSON.stringify({ idempotencyKey: key, input: { id, amount, versions } }),
    })
    return { status: response.status, body: await response.json() as {outcome: string, receipt: unknown, code?: string} }
  }
  try {
    let baseState: ReturnType<typeof state> | undefined
    for (const [invalid, reason] of [
      [source.replace(/artifactSha256: "[a-f0-9]{64}"/, 'artifactSha256: "' + "0".repeat(64) + '"'), "promoted ontology"],
      [source.split("\n").filter(line => !line.includes('legId: "mass-in"') && !line.includes('legId: "items-out"')).join("\n"), "ledger.template.unbalanced_coefficient"],
    ] as const) {
      writeFileSync(app, invalid)
      const rejected: import("node:child_process").SpawnSyncReturns<string> = spawnSync(nornBin, args(database), { env, encoding: "utf8", timeout: 15_000 })
      assert.notEqual(rejected.status, 0)
      assert((rejected.stdout + rejected.stderr).includes(reason))
      const current = state(database)
      assert.equal(current["_norn_quantity_ledger"]?.length, 0)
      assert.equal(current["_norn_definition_version"]?.length, 1)
      if (baseState) assert.deepEqual(current, baseState)
      baseState = current
    }
    writeFileSync(app, source)
    let receipt: unknown
    await serve(database, async url => {
      const first = await post(url, "request", "posted", String(amount), 0)
      assert.equal(first.status, 200, JSON.stringify(first.body))
      assert.equal(first.body.outcome, "committed")
      receipt = first.body.receipt
      assert(receipt !== null && receipt !== undefined)
      assert.equal(state(database)["_norn_quantity_posting"]?.length, 1)
      assert.equal(state(database)["_norn_quantity_balance"]?.length, 4)
    })
    const restored = join(root, "restored.sqlite")
    const restore = spawnSync(nornBin, ["cell", "restore", database, "--target", restored, "--staging", join(root, "journal"), "--json"], { encoding: "utf8" })
    assert.equal(restore.status, 0, restore.stderr + restore.stdout)
    await serve(restored, async url => {
      const before = state(restored)
      const overLimit = await post(url, "over-limit", "over-limit", "997", 1)
      assert(overLimit.status >= 400 && overLimit.body.outcome !== "committed")
      assert.deepEqual(state(restored), before)
      const retry = await post(url, "request", "posted", String(amount), 0)
      assert.equal(retry.status, 200, JSON.stringify(retry.body))
      assert.equal(retry.body.outcome, "replayed")
      assert.deepEqual(retry.body.receipt, receipt)
      for (const [key, id, attempted, version, status, code] of [
        ["request", "posted", String(amount + 1), 0, 409, "action.idempotency_conflict"],
        ["stale", "stale", "1", 0, 409, "action.quantity.stale_balance_version"],
        ["unfunded", "unfunded", String(-amount - 1), 1, 422, "action.quantity.insufficient_available"],
      ] as const) {
        const denied = await post(url, key, id, attempted, version)
        assert.equal(denied.status, status, JSON.stringify(denied.body))
        assert.equal(denied.body.code, code)
        assert.deepEqual(state(restored), before)
      }
    })
  } finally { rmSync(root, { force: true, recursive: true }) }
}, 90_000)
