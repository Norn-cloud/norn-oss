import { adapters, studioIdentity } from "../exact/operations.ts"
import { openWork } from "../exact/work-session.ts"
import { engine, member } from "./session.ts"
import { company, suppliers } from "./story.ts"

const { url = "http://127.0.0.1:8791", as = "sam", supplier = suppliers[0]!.reference, product = "Olive oil 1 L", ...typed } = Object.fromEntries(process.argv.slice(2).map(part => {
  const at = part.indexOf("=")
  if (at < 1) throw Error("Usage: bun demo/order.ts units=8000 cost=546 [price=600] [ordered=2026-12-24] [promised=2027-01-03] [number=PO-900] [supplier=SUP-1] [as=sam] [url=http://127.0.0.1:8791]")
  return [part.slice(0, at), part.slice(at + 1)]
}))
const given = (text: string | undefined, otherwise: unknown): unknown => {
  if (text === undefined) return otherwise
  try { return JSON.parse(text) } catch { return text }
}
const today = Date.now(), date = (days: number) => new Date(today + days * 86_400_000).toISOString().slice(0, 10)
const reference = typed.number ?? "PO-" + today
const person = await member(url, as)
const send = await engine(person)
const response = await send("/v2/actions/supply.create", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({
  ids: { supplier, record: reference, event: "event-" + reference }, idempotencyKey: typed.key ?? "order-" + reference,
  input: { reference, currency: company.currency, product, units: given(typed.units, 1200), unit_cost_minor: given(typed.cost, 546), unit_price_minor: given(typed.price, 600),
    ordered_on: typed.ordered ?? date(0), promised_on: typed.promised ?? date(10) } }) })
const result = await response.json() as { ok: boolean, receiptHash?: string, refusal?: { code: string } }
const screen = await openWork(person, adapters, "g-supply-record", (await studioIdentity(person)).workPin!)
if (result.refusal) console.log("Refused:", screen.adapter?.refusalMessage?.(result.refusal.code) ?? result.refusal.code)
else console.log("Recorded:", reference, result.receiptHash)
console.log(response.status, JSON.stringify(result, null, 2))
