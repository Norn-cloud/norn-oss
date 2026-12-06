import { Database } from "bun:sqlite"
import { expect, test } from "bun:test"
import { spawn, spawnSync } from "node:child_process"
import { once } from "node:events"
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { createInterface } from "node:readline"
import { TOOL_ROOT } from "../src/profile.ts"

const nornBin = process.env.NORN_BIN
if (process.env.CI && !nornBin) throw new Error("quantity ledger test requires NORN_BIN")

test("authored conserved quantities install, post and restore atomically", async () => {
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
      const rejected = spawnSync(nornBin, args(database), { env, encoding: "utf8", timeout: 15_000 })
      expect(rejected.status).not.toBe(0)
      expect(rejected.stdout + rejected.stderr).toContain(reason)
      const current = state(database)
      expect(current["_norn_quantity_ledger"]).toHaveLength(0)
      expect(current["_norn_definition_version"]).toHaveLength(1)
      if (baseState) expect(current).toEqual(baseState)
      baseState = current
    }
    writeFileSync(app, source)
    let receipt: unknown
    await serve(database, async url => {
      const first = await post(url, "request", "posted", "10", 0)
      expect(first.status, JSON.stringify(first.body)).toBe(200)
      expect(first.body.outcome).toBe("committed")
      receipt = first.body.receipt
      expect(state(database)["_norn_quantity_posting"]).toHaveLength(1)
      expect(state(database)["_norn_quantity_balance"]).toHaveLength(4)
    })
    const restored = join(root, "restored.sqlite")
    const restore = spawnSync(nornBin, ["cell", "restore", database, "--target", restored, "--staging", join(root, "journal"), "--json"], { encoding: "utf8" })
    expect(restore.status, restore.stderr + restore.stdout).toBe(0)
    await serve(restored, async url => {
      const before = state(restored)
      const retry = await post(url, "request", "posted", "10", 0)
      expect(retry.status, JSON.stringify(retry.body)).toBe(200)
      expect(retry.body.outcome).toBe("replayed")
      expect(retry.body.receipt).toEqual(receipt)
      for (const [key, id, amount, version, status, code] of [
        ["request", "posted", "11", 0, 409, "action.idempotency_conflict"],
        ["stale", "stale", "1", 0, 409, "action.quantity.stale_balance_version"],
        ["unfunded", "unfunded", "-11", 1, 422, "action.quantity.insufficient_available"],
      ] as const) {
        const denied = await post(url, key, id, amount, version)
        expect(denied.status, JSON.stringify(denied.body)).toBe(status)
        expect(denied.body.code).toBe(code)
        expect(state(restored)).toEqual(before)
      }
    })
  } finally { rmSync(root, { force: true, recursive: true }) }
}, 90_000)
