import { spawnSync } from "node:child_process"
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { pathToFileURL } from "node:url"
import { actionCaller, createNornClient, hostedTransport, wasmLocalCell } from "../../../tools/norn-ts/src/client/index.ts"
import { CLI, Dev, env, native } from "../../../tools/norn-ts/test/dev-harness.ts"

const [pkgDir] = process.argv.slice(2)
if (!native || !pkgDir) throw new Error("usage: NORN_DEV_HOST_BIN=<norn-dev-host> NORN_BIN=<norn> bun v2_dev_host.ts <cell-wasm-pkg-dir>")
const wasm = await import(pathToFileURL(resolve(pkgDir, "norn_cell_wasm.js")).href)
wasm.initSync({ module: readFileSync(resolve(pkgDir, "norn_cell_wasm_bg.wasm")) })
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
const expect = (what: string, ok: boolean, got: unknown) => ok || fail(`${what}: ${JSON.stringify(got)}`)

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
  const principals = [{ actor: "sam", roles: ["cashier", "supervisor"] }, { actor: "cal", roles: ["cashier"] }, { actor: "vic", roles: ["auditor"] }]
  writeFileSync(join(dir, "norn.json"), JSON.stringify({ ...manifest, dev: { ...manifest.dev, principals } }, null, 2))
  dev = new Dev(dir)
  const ready = await dev.next("ready", 0)
  const tokens = Object.fromEntries(principals.map(({ actor }, n) => [actor, readFileSync(join(dir, `.norn/dev.principal.${n + 1}.token`), "utf8").trim()]))
  const as = (who: string) => (url: string, init: RequestInit = {}) => fetch(url, { ...init, headers: { ...init.headers, authorization: `Bearer ${tokens[who]}` } })
  const post = async (who: string, path: string, message: unknown) => {
    const response = await as(who)(`${ready.url}${path}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(message) })
    return { status: response.status, body: await response.json() as Record<string, any> }
  }
  const route = (action: string, verb = "") => `/v2/actions/treasury.${action}${verb ? `/${verb}` : ""}`

  for (const [action, ids, input] of [["open_drawer", { drawer: "d1" }, { expected_balance: "1000.00", currency: "EGP" }], ["open_shift", { shift: "s1" }, { opened_on: "2026-12-09" }]] as const) {
    const seeded = await post("sam", route(action), { ids, input, idempotencyKey: `seed-${action}` })
    expect(`seed ${action}`, seeded.status === 200, seeded)
  }

  const counting = { ids: { shift: "s1", drawer: "d1", count: "c1" } }
  const cleared = await post("sam", route("reconcile_count", "snapshot"), counting)
  const masked = await post("cal", route("reconcile_count", "snapshot"), counting)
  const drawer = (snapshot: Record<string, any>) => snapshot.rows?.find((row: Record<string, any>) => row.key === "d1")?.values ?? {}
  expect("cleared snapshot", cleared.status === 200 && drawer(cleared.body).expected_balance !== undefined, cleared)
  expect("masked snapshot", masked.status === 200 && drawer(masked.body).expected_balance === undefined && drawer(masked.body).currency === "EGP", masked)
  const outsider = await post("vic", route("reconcile_count", "snapshot"), counting)
  expect("outsider snapshot", outsider.status === 403 && outsider.body.code === "authz.denied", outsider)

  const definitions = await post("sam", route("begin_count", "definitions"), {})
  expect("definitions", definitions.status === 200 && definitions.body.authoring !== undefined, definitions)
  const snapshot = await post("sam", route("begin_count", "snapshot"), { ids: { shift: "s1" }, idempotencyKey: "b1" })
  expect("begin_count snapshot", snapshot.status === 200, snapshot)
  const begin = actionCaller<{ ids: Record<string, string>; input: Record<string, never> }, unknown>("treasury.begin_count", { shift: "treasury.CashShift" }, {})
  const client = createNornClient(hostedTransport(ready.url, as("sam")), { local: wasmLocalCell(wasm, definitions.body, snapshot.body), nextTurn: () => "b1" })
  const checked = await client.check(begin, { ids: { shift: "s1" }, input: {} })
  if (!checked.canRun) fail(`local preflight refused begin_count: ${JSON.stringify(checked.refusal)}`)
  const result = await checked.submit({ ids: { shift: "s1" }, input: {} }, checked.proof)
  const settled = client.useNornAction(begin).settlement
  expect("begin_count commit", result.ok && settled?.status === "committed" && settled.receiptHash.startsWith("sha256:") && settled.previewMatched === true, settled)

  const reconcile = { ...counting, input: { counted: "990.00" }, idempotencyKey: "r1" }
  const denied = await post("vic", route("reconcile_count", "capability"), reconcile)
  expect("outsider capability", denied.status === 200 && denied.body.claims?.decision === "deny", denied)
  const refused = await post("vic", route("reconcile_count"), reconcile)
  expect("outsider commit", refused.status === 403 && refused.body.refusal?.code === "authz.denied", refused)
  const unknown = await post("sam", route("reconcile_count", "cancel"), reconcile)
  expect("unknown verb", unknown.body.code === "route.not_found", unknown)
  const unapproved = await post("sam", route("reconcile_count"), reconcile)
  expect("unapproved declassify", unapproved.body.ok === false && typeof unapproved.body.refusal?.code === "string", unapproved)
  console.log(`dev host ${ready.url}: begin_count checked in wasm and committed ${settled.receiptHash}; snapshots masked without clearance; reconcile_count refused ${unapproved.body.refusal.code} (no recorded declassify approval)`)
} catch (error) {
  throw dev ? dev.explain(error) : error
} finally {
  await dev?.stop()
  rmSync(root, { recursive: true, force: true })
}
process.exit(0)
