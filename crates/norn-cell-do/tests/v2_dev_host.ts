import { spawnSync } from "node:child_process"
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { CLI, Dev, env, native } from "../../../tools/norn-ts/test/dev-harness.ts"

if (!native) throw new Error("usage: NORN_DEV_HOST_BIN=<norn-dev-host> NORN_BIN=<norn> bun v2_dev_host.ts")
const fixture = readFileSync(resolve(import.meta.dir, "../../../fixtures/authoring_v2/treasury/treasury.ts"), "utf8")
const seeds = `
export const openDrawer = Norn.action(treasury, {
  id: "open_drawer",
  produces: { drawer: CashDrawer },
  input: { expected_balance: CashDrawer.properties.expected_balance, currency: CashDrawer.properties.currency },
  decide: (ctx) => ({ write: { drawer: { expected_balance: ctx.input.expected_balance, currency: ctx.input.currency } } }),
})

export const openShift = Norn.action(treasury, {
  id: "open_shift",
  produces: { shift: CashShift },
  input: { opened_on: CashShift.properties.opened_on },
  decide: (ctx) => ({ write: { shift: { opened_on: ctx.input.opened_on } } }),
})
`
function fail(message: string): never {
  throw new Error(message)
}

const root = mkdtempSync(join(tmpdir(), "norn-v2-dev-host-"))
const dir = join(root, "cash")
let dev: Dev | undefined
try {
  const init = spawnSync(process.execPath, [CLI, "init", dir, "--no-install"], { env, encoding: "utf8" })
  if (init.status !== 0) fail(`norn init failed: ${init.stdout}${init.stderr}`)
  rmSync(join(dir, "src"), { recursive: true })
  mkdirSync(join(dir, "src"))
  writeFileSync(join(dir, "src/treasury.ts"), fixture + seeds)
  const manifest = JSON.parse(readFileSync(join(dir, "norn.json"), "utf8"))
  manifest.dev = { ...manifest.dev, principals: [{ actor: "sam", roles: ["cashier", "supervisor"] }, { actor: "vic", roles: ["auditor"] }] }
  writeFileSync(join(dir, "norn.json"), JSON.stringify(manifest, null, 2))
  dev = new Dev(dir)
  const ready = await dev.next("ready", 0)
  const token = (n: number) => readFileSync(join(dir, `.norn/dev.principal.${n}.token`), "utf8").trim()
  const tokens: Record<string, string> = { sam: token(1), vic: token(2) }
  const post = async (who: string, path: string, message: unknown) => {
    const response = await fetch(`${ready.url}${path}`, { method: "POST", headers: { authorization: `Bearer ${tokens[who]}`, "content-type": "application/json" }, body: JSON.stringify(message) })
    return { status: response.status, body: await response.json() as Record<string, any> }
  }
  const msg = (action: string, ids: Record<string, string>, input: Record<string, string>, turn: string) => ({ actionId: `treasury.${action}`, ids, input, idempotencyKey: turn })
  const route = (action: string, verb = "") => `/v2/actions/treasury.${action}${verb ? `/${verb}` : ""}`
  const expect = (what: string, ok: boolean, got: unknown) => ok || fail(`${what}: ${JSON.stringify(got)}`)

  for (const [action, call] of [["open_drawer", msg("open_drawer", { drawer: "d1" }, { expected_balance: "1000.00", currency: "EGP" }, "seed-d1")], ["open_shift", msg("open_shift", { shift: "s1" }, { opened_on: "2026-12-09" }, "seed-s1")]] as const) {
    const seeded = await post("sam", route(action), call)
    expect(`seed ${action}`, seeded.status === 200, seeded)
  }
  const begin = msg("begin_count", { shift: "s1" }, {}, "b1")
  const reconcile = msg("reconcile_count", { shift: "s1", drawer: "d1", count: "c1" }, { counted: "990.00" }, "r1")
  for (const [action, call] of [["begin_count", begin], ["reconcile_count", reconcile]] as const) {
    const issued = await post("sam", route(action, "capability"), call)
    expect(`${action} capability`, issued.status === 200 && issued.body.claims?.decision === "allow", issued)
    const preflight = await post("sam", route(action, "preflight"), call)
    expect(`${action} preflight`, preflight.status === 200 && preflight.body.ok === true, preflight)
    if (action === "reconcile_count") {
      const denied = await post("vic", route(action, "capability"), call)
      expect("viewer capability", denied.status === 200 && denied.body.claims?.decision === "deny", denied)
      const refused = await post("vic", route(action), call)
      expect("viewer commit", refused.status === 403 && refused.body.refusal?.code === "authz.denied", refused)
      const unknown = await post("sam", route(action, "cancel"), call)
      expect("unknown verb", unknown.body.refusal?.code === "route.not_found", unknown)
    }
    const committed = await post("sam", route(action), call)
    expect(`${action} commit`, committed.status === 200 && String(committed.body.receiptHash).startsWith("sha256:"), committed)
    if (action === "reconcile_count") console.log(`dev host: ${ready.url} issued, preflighted and committed treasury.reconcile_count (${committed.body.receiptHash}); viewer refused authz.denied`)
  }
} catch (error) {
  throw dev ? dev.explain(error) : error
} finally {
  await dev?.stop()
  rmSync(root, { recursive: true, force: true })
}
process.exit(0)
