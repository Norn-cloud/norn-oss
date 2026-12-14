import { currentProcess, exit, spawn, spawnSync } from "../../../tools/norn-ts/src/runtime-process.ts"
import { ValidationError } from "../../../tools/norn-ts/src/validation.ts"
import { Effect, Console } from "../../../tools/norn-ts/src/script-runtime.ts"
import assert from "node:assert/strict"
import { environment } from "../../../tools/norn-ts/src/environment.ts"
const settings = environment("NORN_BIN", "NORN_DEV_HOST_BIN")
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "../../../tools/norn-ts/src/file-system.ts"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { createInterface } from "node:readline"
import { pathToFileURL } from "node:url"
import { actionCaller, createNornClient, hostedTransport, wasmLocalCell } from "../../../tools/norn-ts/src/client/index.ts"

if (currentProcess().argv[2] === "--worker") {
  const artifacts = JSON.parse(readFileSync(currentProcess().argv[3] ?? "", "utf8"))
  currentProcess().stdout.write(`${JSON.stringify({ event: "compiled", gen: 1, sourceDigest: "treasury", ok: true, artifacts, definitions: [], sourceMap: [] })}\n`)
  // The host keeps this pipe open for the worker's lifetime.
  await Bun.stdin.text()
  exit(0)
}
const [pkgDir] = currentProcess().argv.slice(2)
const { NORN_BIN: norn, NORN_DEV_HOST_BIN: host } = settings
if (!norn || !host || !pkgDir) assert.fail("usage: NORN_DEV_HOST_BIN=<norn-dev-host> NORN_BIN=<norn> bun v2_dev_host.ts <cell-wasm-pkg-dir>")
const wasm = await import(pathToFileURL(resolve(pkgDir, "norn_cell_wasm.js")).href)
wasm.initSync({ module: readFileSync(resolve(pkgDir, "norn_cell_wasm_bg.wasm")) })
const fixture = readFileSync(resolve(import.meta.dir, "../../../fixtures/authoring_v2/treasury/treasury.ts"), "utf8")
const seeds = `
export const Float = Norn.object(treasury, {
  name: "Float",
  implements: ["finance.CashContainer"],
  properties: { expected_balance: marking("treasury.blind_count", T.decimal({ scale: 2, lo: "0", hi: "1000000.00" })), currency: T.enum(["EGP", "USD"]) },
})
export const openDrawer = Norn.action(treasury, {
  id: "open_drawer",
  produces: { drawer: Float },
  input: { currency: Float.properties.currency },
  decide: (ctx) => ({ write: { drawer: { expected_balance: E.dec("1000.00"), currency: ctx.input.currency } } }),
})
`
function fail(message: string): never {
  assert.fail(message)
}
const expect = (what: string, ok: boolean, got: unknown) => ok || fail(`${what}: ${JSON.stringify(got)}`)

const root = mkdtempSync(join(tmpdir(), "norn-v2-dev-host-"))
const dir = join(root, "cash")
const principals = [{ actor: "sam", roles: ["cashier", "supervisor"] }, { actor: "cal", roles: ["cashier"] }, { actor: "vic", roles: ["auditor"] }]
type Row = { readonly key: string; readonly values: Readonly<Record<string, unknown>> }
type Body = {
  readonly receiptHash?: unknown
  readonly code?: string
  readonly authoring?: unknown
  readonly rows?: ReadonlyArray<Row>
  readonly claims?: { readonly decision?: string }
  readonly refusal?: { readonly code?: string }
}
type Ready = { readonly event: string; readonly url: string }
const events: Array<unknown> = []
let stderr = ""
mkdirSync(join(dir, "src"), { recursive: true })
writeFileSync(join(dir, "src/treasury.ts"), fixture + seeds)
writeFileSync(join(dir, "norn.json"), JSON.stringify({ format: "norn-project/1", name: "cash", sources: ["src"], scope: { orgId: "local", environmentId: "dev" }, dev: { port: 0, actor: "local:developer", principals }, cell: ".norn/cell.sqlite" }))
const compiled = spawnSync(norn, ["compile", join(dir, "src/treasury.ts"), "--org", "local", "--env", "dev", "--out", join(root, "artifacts.json")], { encoding: "utf8" })
if (compiled.status !== 0) assert.fail(`norn compile failed: ${compiled.stdout}${compiled.stderr}`)
const dev = spawn(host, ["--project", dir, "--json", "--port", "0", "--", currentProcess().execPath, import.meta.path, "--worker", join(root, "artifacts.json")])
dev.stderr.on("data", (chunk: Buffer) => { stderr = (stderr + chunk.toString()).slice(-16_384) })
const lines = createInterface({ input: dev.stdout })
await Effect.runPromise(Effect.ensuring(Effect.gen(function* () {
  const ready = yield* Effect.callback<Ready, ValidationError>(resume => {
    dev.once("exit", code => resume(Effect.fail(new ValidationError(`norn-dev-host exited ${code}`))))
    lines.on("line", (line) => {
      if (!line.trim()) return
      const event: Ready = JSON.parse(line)
      events.push(event)
      if (event.event === "ready") resume(Effect.succeed(event))
    })
  }).pipe(Effect.timeout("120 seconds"))
  const tokens = Object.fromEntries(principals.map(({ actor }, n) => [actor, readFileSync(join(dir, `.norn/dev.principal.${n + 1}.token`), "utf8").trim()]))
  const as = (who: string) => (url: string, init: RequestInit = {}) => fetch(url, { ...init, headers: { ...init.headers, authorization: `Bearer ${tokens[who]}` } })
  const post = (who: string, path: string, message: unknown) => Effect.gen(function* () {
      const response = (yield* Effect.promise(() => as(who)(`${ready.url}${path}`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify(message) })))
      return { status: response.status, body: (yield* Effect.promise(() => response.json())) as Body }
    })
  const route = (action: string, verb = "") => `/v2/actions/treasury.${action}${verb ? `/${verb}` : ""}`

  const drawer = (input: Record<string, string>, key: string) => ({ ids: { drawer: key }, input, idempotencyKey: `open-${key}` })
  const seeded = yield* post("sam", route("open_drawer"), drawer({ currency: "EGP" }, "d1"))
  expect("seed d1", seeded.status === 200 && String(seeded.body.receiptHash).startsWith("sha256:"), seeded)

  const read = { ids: { drawer: "d1" } }
  const row = (snapshot: Body): Readonly<Record<string, unknown>> => snapshot.rows?.find(found => found.key === "d1")?.values ?? {}
  const cleared = yield* post("sam", route("open_drawer", "snapshot"), read)
  const masked = yield* post("cal", route("open_drawer", "snapshot"), read)
  expect("cleared snapshot", cleared.status === 200 && row(cleared.body).expected_balance !== undefined, cleared)
  expect("masked snapshot", masked.status === 200 && row(masked.body).expected_balance === undefined && row(masked.body).currency === "EGP", masked)
  const outsider = yield* post("vic", route("open_drawer", "snapshot"), read)
  expect("outsider snapshot", outsider.status === 403 && outsider.body.code === "authz.denied", outsider)

  const definitions = yield* post("sam", route("open_drawer", "definitions"), {})
  expect("definitions", definitions.status === 200 && definitions.body.authoring !== undefined, definitions)
  const call = { ids: { drawer: "d2" }, input: { currency: "USD" } }
  const snapshot = yield* post("sam", route("open_drawer", "snapshot"), { ids: call.ids, idempotencyKey: "o2" })
  expect("d2 snapshot", snapshot.status === 200, snapshot)
  const openDrawer = actionCaller<typeof call, unknown>("treasury.open_drawer", { drawer: "treasury.Float" }, {
    currency: { kind: "enum", values: ["EGP", "USD"] },
  })
  const client = createNornClient(hostedTransport(ready.url, as("sam")), { local: wasmLocalCell(wasm, definitions.body, snapshot.body), nextTurn: () => "o2" })
  const checked = yield* Effect.promise(() => client.check(openDrawer, call))
  if (!checked.canRun) fail(`the wasm preflight refused open_drawer: ${JSON.stringify(checked.refusal)}`)
  const result = yield* Effect.promise(() => checked.submit(call, checked.proof))
  const settled = client.useNornAction(openDrawer).settlement
  if (!result.ok || settled?.status !== "committed" || !settled.receiptHash.startsWith("sha256:") || settled.previewMatched !== true) return fail(`open_drawer commit: ${JSON.stringify(settled)}`)

  const later = drawer({ currency: "EGP" }, "d3")
  const denied = yield* post("vic", route("open_drawer", "capability"), later)
  expect("outsider capability", denied.status === 200 && denied.body.claims?.decision === "deny", denied)
  const refused = yield* post("vic", route("open_drawer"), later)
  expect("outsider commit", refused.status === 403 && refused.body.refusal?.code === "authz.denied", refused)
  const unknown = yield* post("sam", route("open_drawer", "cancel"), later)
  expect("unknown verb", unknown.body.code === "route.not_found", unknown)
  yield* Console.log(`dev host ${ready.url}: open_drawer previewed in wasm from the served definitions and snapshot, committed ${settled.receiptHash}; snapshots masked without clearance; outsider refused authz.denied`)
}).pipe(Effect.catchCause(cause => Effect.fail(new ValidationError(`${String(cause)}\n--- norn-dev-host stderr:\n${stderr}\n--- events:\n${events.map(event => JSON.stringify(event)).join("\n")}`)))), Effect.gen(function* () {
  if (dev.exitCode === null) yield* Effect.callback<void>(resume => {
    dev.once("exit", () => resume(Effect.void))
    dev.kill("SIGTERM")
  })
  rmSync(root, { recursive: true, force: true })
})))
exit(0)
