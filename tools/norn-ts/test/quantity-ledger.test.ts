import { spawn, spawnSync } from "../src/runtime-process.ts"
import { randomUUID } from "node:crypto"
import { request } from "../src/script-runtime.ts"
import { environment } from "../src/environment.ts"
const settings = environment("CI", "NORN_BIN", "NORN_DEV_TOKEN", "HOME", "PATH", "TMPDIR", "LD_LIBRARY_PATH", "RUSTUP_TOOLCHAIN", "CARGO_HOME", "CARGO_TARGET_DIR")
import { Database } from "bun:sqlite"
import { test } from "bun:test"
import assert from "node:assert/strict"
import { once } from "node:events"
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "../src/file-system.ts"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { createInterface } from "node:readline"
import { TOOL_ROOT } from "../src/profile.ts"
import { Effect, between, checkProperty } from "./property.ts"

const nornBin = settings.NORN_BIN
if (settings.CI && !nornBin) assert.fail("quantity ledger test requires NORN_BIN")

  function state(db: string): Record<string, unknown[]> {
      if (!existsSync(db)) return {}
      const conn = new Database(db, { readonly: true })
      return Effect.runSync(Effect.ensuring(Effect.sync(() => {
        const tables = conn.query<{name: string}, []>("SELECT name FROM sqlite_schema WHERE type='table' ORDER BY name").all()
        return Object.fromEntries(tables.map(({ name }) => [name, conn.query('SELECT * FROM "' + name.replaceAll('"', '""') + '"').all()]))
      }), Effect.sync(() => { conn.close(false) })))
    }

test.skipIf(!nornBin)("restore conserves a transfer across retries and rejected writes", () => Effect.runPromise(checkProperty(
  "a restored cell replays the receipt and refuses every conflicting or unfunded write without changing state",
  between(1, 99),
  amount => Effect.gen(function* () {
    if (!nornBin) return
    const root = mkdtempSync(join(tmpdir(), "norn-quantity-"))
    const fixtures = join(TOOL_ROOT, "../../verification")
    const source = readFileSync(join(fixtures, "quantity-ledger/book.ts"), "utf8")
    const ontology = JSON.parse(readFileSync(join(fixtures, "ontology/packs/quantity-units-v0/pack.json"), "utf8"))
    const token = randomUUID()
    const env = { ...settings, NORN_DEV_TOKEN: token }
    const database = join(root, "cell.sqlite")
    const app = join(root, "book.ts")
    const base = join(root, "units.json")
    writeFileSync(base, JSON.stringify({ ...ontology, lifecycle: "active" }))
    const args = (db: string) => ["dev", "--org", "org_demo", "--env", "dev", "--bind", "127.0.0.1:0",
      "--db", db, "--base", base, "--source", app]

    function serve(db: string, run: (url: string) => Effect.Effect<void>) { return Effect.gen(function* () {
        const child = spawn(nornBin!, args(db), { env, stdio: ["ignore", "pipe", "pipe"] })
        const stopped = once(child, "exit")
        let detail = ""
        child.stdout.on("data", chunk => { detail += chunk })
        return (yield* Effect.ensuring(Effect.gen(function* () {
            const lines = createInterface({ input: child.stderr })[Symbol.asyncIterator]()
            for (;;) {
              const next = (yield* Effect.promise(() => lines.next()))
              if (next.done) break
              const line = next.value
              const url = /^norn dev listening on (http:\/\/\S+)/.exec(line)?.[1]
              if (url) { yield* run(url); return }
              detail += line
            }
            assert.fail(detail)
          }), Effect.gen(function* () { child.kill(); yield* Effect.promise(() => stopped) })))
      }) }
    function post(url: string, key: string, id: string, amount: string, version: number) { return Effect.gen(function* () {
        const versions = ["source", "stock"].flatMap(account => ["grams", "items"].map(unit => ({account, unit, layer: "posted", version})))
        const response = (yield* Effect.orDie(request(url + "/v1/actions/inventory.transfer:call?orgId=org_demo&environmentId=dev", {
          method: "POST", headers: { "content-type": "application/json", "X-Norn-Dev-Token": token, "X-Norn-Actor": "tester", "X-Norn-Roles": "admin" },
          body: JSON.stringify({ idempotencyKey: key, input: { id, amount, versions } }),
        })))
        return { status: response.status, body: (yield* Effect.promise(() => response.json())) as {outcome: string, receipt: unknown, code?: string} }
      }) }
    ;(yield* Effect.ensuring(Effect.gen(function* () {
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
        yield* serve(database, (url) => Effect.gen(function* () {
            const first = (yield* post(url, "request", "posted", String(amount), 0))
            assert.equal(first.status, 200, JSON.stringify(first.body))
            assert.equal(first.body.outcome, "committed")
            receipt = first.body.receipt
            assert(receipt !== null && receipt !== undefined)
            assert.equal(state(database)["_norn_quantity_posting"]?.length, 1)
            assert.equal(state(database)["_norn_quantity_balance"]?.length, 4)
          }))
        const restored = join(root, "restored.sqlite")
        const restore = spawnSync(nornBin, ["cell", "restore", database, "--target", restored, "--staging", join(root, "journal"), "--json"], { encoding: "utf8" })
        assert.equal(restore.status, 0, restore.stderr + restore.stdout)
        yield* serve(restored, (url) => Effect.gen(function* () {
            const before = state(restored)
            const overLimit = (yield* post(url, "over-limit", "over-limit", "997", 1))
            assert(overLimit.status >= 400 && overLimit.body.outcome !== "committed")
            assert.deepEqual(state(restored), before)
            const retry = (yield* post(url, "request", "posted", String(amount), 0))
            assert.equal(retry.status, 200, JSON.stringify(retry.body))
            assert.equal(retry.body.outcome, "replayed")
            assert.deepEqual(retry.body.receipt, receipt)
            for (const [key, id, attempted, version, status, code] of [
              ["request", "posted", String(amount + 1), 0, 409, "action.idempotency_conflict"],
              ["stale", "stale", "1", 0, 409, "action.quantity.stale_balance_version"],
              ["unfunded", "unfunded", String(-amount - 1), 1, 422, "action.quantity.insufficient_available"],
            ] as const) {
              const denied = (yield* post(url, key, id, attempted, version))
              assert.equal(denied.status, status, JSON.stringify(denied.body))
              assert.equal(denied.body.code, code)
              assert.deepEqual(state(restored), before)
            }
          }))
      }), Effect.sync(() => { rmSync(root, { force: true, recursive: true }) })))
  }),
  { runs: 3, maxShrinks: 0 },
)), 270_000)
