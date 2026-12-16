import { currentProcess, exit } from "../../../../tools/norn-ts/src/runtime-process.ts"
import { Effect, Console } from "../../../../tools/norn-ts/src/script-runtime.ts"
import assert from "node:assert/strict"
import { readFileSync } from "../../../../tools/norn-ts/src/file-system.ts"
import { resolve } from "node:path"
import { createInterface } from "node:readline"
import { pathToFileURL } from "node:url"
import { actionCaller, createNornClient, hostedTransport, type NornTransport, type Send, wasmLocalCell } from "../../../../tools/norn-ts/src/client/index.ts"

const [pkgDir, nativeDir] = currentProcess().argv.slice(2)
if (!pkgDir || !nativeDir) assert.fail("usage: bun demo.ts <cell-pkg-dir> <native-out-dir>, spawned by the local_cell test")
const wasm = await import(pathToFileURL(resolve(pkgDir, "norn_cell_wasm.js")).href)
wasm.initSync({ module: readFileSync(resolve(pkgDir, "norn_cell_wasm_bg.wasm")) })
const { definitions, cases } = JSON.parse(readFileSync(resolve(nativeDir, "cases.json"), "utf8"))
function fail(message: string): never {
  assert.fail(message)
}
type NativeCase = {
  msg: { actionId: string; idempotencyKey: string }
  preflight: { canRun: boolean; refusal: { code: string } | null }
  snapshot: string
}

function snapshotOf(actionId: string, refusal: string | null): string {
  const matches = cases.filter(({ msg, preflight, snapshot }: NativeCase) => {
    if (msg.actionId !== actionId || msg.idempotencyKey !== "t1") return false
    const { principal } = JSON.parse(snapshot)
    return principal.subject === "sam" && principal.kind === "user" &&
      preflight.canRun === (refusal === null) && (preflight.refusal?.code ?? null) === refusal
  })
  if (matches.length !== 1) fail(`expected one sam/t1 snapshot for ${actionId} (${refusal ?? "ok"}), got ${matches.length}`)
  return matches[0].snapshot
}

const replies = createInterface({ input: currentProcess().stdin })[Symbol.asyncIterator]()
const viaHost: Send = (url, init) => Effect.runPromise(Effect.gen(function* () {
    currentProcess().stdout.write(`POST ${new URL(url).pathname} ${String(init?.body)}\n`)
    const reply: string = ((yield* Effect.promise(() => replies.next()))).value ?? fail("the host closed")
    const space = reply.indexOf(" ")
    return new Response(reply.slice(space + 1), { status: Number(reply.slice(0, space)), headers: { "content-type": "application/json" } })
  }))
const hosted = hostedTransport("https://cell.local", viaHost)
const offline: NornTransport = hostedTransport("https://cell.local", () => Promise.reject(new Error("offline")))
const dropped: NornTransport = { ...hosted, submit: () => Promise.reject(new Error("connection reset")) }
const reconcile = actionCaller<{ ids: Record<string, string>; input: { counted: string } }, unknown>(
  "treasury.reconcile_count",
  { shift: "treasury.CashShift", drawer: "treasury.CashDrawer", count: "treasury.CashCount" },
  { counted: { kind: "decimal", scale: 2, lo: "0", hi: "1000000.00" } },
)
const call = (turn: string) => ({ ids: { shift: "s1", drawer: "d1", count: `c-${turn}` }, input: { counted: "990.00" } })
const open = snapshotOf("treasury.reconcile_count", null)
const now = () => 1_000
const client = (transport: NornTransport, snapshot: string, turn: string) => createNornClient(transport, { local: wasmLocalCell(wasm, definitions, snapshot), nextTurn: () => turn, now })

const unsigned = await client(offline, open, "t1").check(reconcile, call("t1"))
if (unsigned.canRun || unsigned.refusal.code !== "authz.token_missing" || unsigned.refusal.explanation !== "Refresh permissions.") fail(`expected a refresh refusal, got ${JSON.stringify(unsigned.refusal)}`)

const live = client(hosted, open, "t1")
const allowed = await live.check(reconcile, call("t1"))
if (!allowed.canRun || allowed.optimisticPreview === null) fail(`expected an admitted preview, got ${JSON.stringify(allowed.refusal)}`)
const states: Array<string> = []
live.subscribe(() => states.push(live.useNornAction(reconcile).settlement?.status ?? "none"))
const result = await allowed.submit(call("t1"), allowed.proof)
const settled = live.useNornAction(reconcile).settlement
if (!result.ok || settled?.status !== "committed" || !settled.receiptHash.startsWith("sha256:") || settled.previewMatched !== true) fail(`expected the hosted receipt to match the preview, got ${JSON.stringify(settled)}`)
if (states.join(",") !== "pending,committed") fail(`settlement ${states.join(",")}`)

const begin = actionCaller<{ ids: Record<string, string>; input: Record<string, never> }, unknown>("treasury.begin_count", { shift: "treasury.CashShift" }, {})
const closedCell = wasmLocalCell(wasm, definitions, snapshotOf("treasury.begin_count", "treasury.shift_not_open"))
const blocked = await createNornClient(hosted, { local: closedCell, nextTurn: () => "t1", now }).check(begin, { ids: { shift: "s1" }, input: {} })
if (blocked.canRun || blocked.refusal.code !== "treasury.shift_not_open" || blocked.refusal.reason === null) fail(`expected shift_not_open with a reason, got ${JSON.stringify(blocked.refusal)}`)
const fix = closedCell.explain(blocked.refusal).fix
if (fix.length === 0) fail("refusal carries no fix")

const lost = client(dropped, open, "t9")
const retry = await lost.check(reconcile, call("t9"))
const lostStates: Array<string> = []
lost.subscribe(() => lostStates.push(lost.useNornAction(reconcile).settlement?.status ?? "none"))
const unknown = retry.canRun ? await retry.submit(call("t9"), retry.proof) : fail(`expected t9 to run, got ${JSON.stringify(retry.refusal)}`)
const outcome = lost.useNornAction(reconcile).settlement
if (unknown.ok || unknown.refusal.code !== "norn.submit.unknown" || outcome?.status !== "unknown" || outcome.idempotencyKey !== "t9" || lostStates.join(",") !== "pending,unknown") {
  fail(`expected an unknown outcome, got ${JSON.stringify(outcome)}`)
}
Effect.runSync(Console.log(`demo: offline ${unsigned.refusal.code}; hosted commit ${settled.receiptHash} == preview; refused locally (${blocked.refusal.code}: ${fix}); lost reply settles ${outcome.status}`))
exit(0)
