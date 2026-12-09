import { readFileSync } from "node:fs"
import { resolve } from "node:path"
import { pathToFileURL } from "node:url"
import { actionCaller, createNornClient, type NornTransport, wasmLocalCell } from "../../../../tools/norn-ts/src/client/index.ts"

const [pkgDir, nativeDir] = process.argv.slice(2)
if (!pkgDir || !nativeDir) throw new Error("usage: bun demo.ts <cell-pkg-dir> <native-out-dir>")
const wasm = await import(pathToFileURL(resolve(pkgDir, "norn_cell_wasm.js")).href)
wasm.initSync({ module: readFileSync(resolve(pkgDir, "norn_cell_wasm_bg.wasm")) })
const { definitions, cases, server } = JSON.parse(readFileSync(resolve(nativeDir, "cases.json"), "utf8"))

const startCount = actionCaller<{ ids: Record<string, string>; input: Record<string, never> }, unknown>("treasury.start_count", { shift: "treasury.CashShift" }, {})
const call = { ids: { shift: "s1" }, input: {} }
const submitted: Array<unknown> = []
const transport: NornTransport = {
  preflight: () => Promise.reject(new Error("the local cell preflights")),
  submit: (_id, body) => {
    submitted.push(body)
    return Promise.resolve({ ok: true, output: server.output, receiptHash: server.receiptHash })
  },
  load: () => Promise.reject(new Error("unused")),
}
function fail(message: string): never {
  throw new Error(message)
}
const snapshotOf = (name: string): string => cases.find((c: { name: string }) => c.name === name)?.snapshot ?? fail(`no case ${name}`)

const blockedCell = wasmLocalCell(wasm, definitions, snapshotOf("sam:start_count:t2"))
const blocked = await createNornClient(transport, { local: blockedCell, nextTurn: () => "t2" }).check(startCount, call)
if (blocked.canRun || blocked.refusal.format !== "norn/refusal@2" || blocked.refusal.code !== "treasury.shift_not_open" || blocked.refusal.reason === null) {
  fail(`expected a norn/refusal@2 shift_not_open with a reason, got ${JSON.stringify(blocked.refusal)}`)
}
const fix = blockedCell.explain(blocked.refusal).fix
if (fix.length === 0) fail("refusal carries no fix")

const client = createNornClient(transport, { local: wasmLocalCell(wasm, definitions, snapshotOf("sam:start_count:t1")), nextTurn: () => "t1" })
const allowed = await client.check(startCount, call)
if (!allowed.canRun || allowed.optimisticPreview === null) fail(`expected an admitted preview, got ${JSON.stringify(allowed.refusal)}`)
const states: Array<string> = []
client.subscribe(() => states.push(client.useNornAction(startCount).settlement?.status ?? "none"))
const result = allowed.canRun ? await allowed.submit(call, allowed.proof) : fail("not runnable")
const settled = client.useNornAction(startCount).settlement
if (!result.ok || settled?.status !== "committed" || settled.receiptHash !== server.receiptHash || settled.previewMatched !== true) {
  fail(`expected the committed receipt to match the preview, got ${JSON.stringify(settled)}`)
}
if (states.join(",") !== "pending,committed" || JSON.stringify(submitted[0]).includes("\"idempotencyKey\":\"t1\"") === false) fail(`settlement ${states.join(",")}`)
console.log(`demo: refused locally (${blocked.refusal.code}: ${fix}); preview == committed ${server.receiptHash}`)
