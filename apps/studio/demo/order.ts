import { loadQueue, prepareStep } from "../exact/work-actions.ts"
import { adapters, studioIdentity } from "../exact/operations.ts"
import { app, rulesWorkspace, source } from "./seed-rules.ts"
import { engine, member } from "./session.ts"
import { people, suppliers } from "./story.ts"

const { url = "http://127.0.0.1:8791", as = "sam", ...typed } = Object.fromEntries(process.argv.slice(2).map(part => {
  const at = part.indexOf("=")
  if (at < 1) throw Error("Usage: bun demo/order.ts cost=43680 [units=8000] [product=\"Olive oil 1 L\"] [supplier=\"Cedar Oils\"] [ordered=2026-12-24] [number=PO-900] [as=sam] [url=http://127.0.0.1:8791]")
  return [part.slice(0, at), part.slice(at + 1)]
}))
const given = (text: string): unknown => { try { return JSON.parse(text) } catch { return text } }
const reference = typed.number ?? "PO-" + Date.now()
const entered = { reference, name: typed.product ?? "Olive oil 1 L", supplier: typed.supplier ?? suppliers[0]!.display_name, units: typed.units ?? "8000",
  order_cost: typed.cost ?? "43680", ordered: typed.ordered ?? new Date().toISOString().slice(0, 10) }
const person = await member(url, as, rulesWorkspace.id)
const send = await engine(person, rulesWorkspace.id)
const key = typed.key ?? "order-" + Date.now()
const submit = () => send(`/v2/actions/${source}.create`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({
  ids: { record: reference, event: reference + "-1" }, idempotencyKey: key,
  input: { ...entered, units: given(entered.units), order_cost: given(entered.order_cost) } }) })
async function delivered(tries = 5) {
  for (let left = tries; ; left--) {
    try {
      const response = await submit()
      return { status: response.status, result: await response.json() as { ok: boolean, receiptHash?: string, refusal?: { code: string } } }
    } catch (error) {
      if (left <= 1) throw Error(`No answer about ${reference}. Send the same order again with number=${reference} key=${key}: it is recorded once.`, { cause: error })
      console.log("No answer. Sending the same order again.")
      await Bun.sleep(1000)
    }
  }
}
const { status, result } = await delivered()
const pin = (await studioIdentity(person)).workPin!
const bounds: Record<string, string> = { least: "The least allowed is", most: "The limit is" }
async function onScreen(code: string) {
  if (code === "action.permission_denied") return `${people.find(person => person.id === as)?.name ?? as} is not allowed to create an order.`
  const { stamp } = await loadQueue(person, adapters, app, pin, "", "", 0, "all")
  const { limit, message } = await prepareStep(person, adapters, app, pin, "", "create-record", { value: "", answers: Object.entries(entered).map(([key, value]) => ({ key, value })) }, stamp)
  return limit.name ? `${limit.name} would be ${limit.value}. ${bounds[limit.kind]} ${limit.bound}.` : message || code
}
if (result.refusal) console.log("Refused:", await onScreen(result.refusal.code).catch(() => result.refusal!.code))
else console.log("Recorded:", reference, result.receiptHash)
console.log(status, JSON.stringify(result, null, 2))
