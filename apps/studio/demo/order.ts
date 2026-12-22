import { adapters, studioIdentity } from "../exact/operations.ts"
import { loadQueue, prepareStep } from "../exact/work-actions.ts"
import { engine, member } from "./session.ts"
import { company, people, suppliers } from "./story.ts"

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
const page = "g-supply-record", pin = (await studioIdentity(person)).workPin!
const bounds: Record<string, string> = { least: "The least allowed is", latest: "The latest allowed is", earliest: "The earliest allowed is" }
async function onScreen(code: string) {
  if (code === "action.permission_denied") return `${people.find(person => person.id === as)?.name ?? as} is not allowed to start a new order.`
  const text = (value: string | undefined, minor: number) => value === undefined || !/^-?\d+$/.test(value) ? value ?? String(minor / 100) : String(Number(value) / 100)
  const values = { x_ref_supplier: supplier, reference, product, units: typed.units ?? "1200", unit_cost_minor: text(typed.cost, 546), unit_price_minor: text(typed.price, 600),
    ordered_on: typed.ordered ?? date(0), promised_on: typed.promised ?? date(10) }
  const { stamp } = await loadQueue(person, adapters, page, pin, "", "", 0, "all")
  const { limit, message } = await prepareStep(person, adapters, page, pin, "", "supply-create", { value: "", answers: Object.entries(values).map(([key, value]) => ({ key, value })) }, stamp)
  return limit.name ? `${limit.name} would be ${limit.value}. ${bounds[limit.kind.split("-")[0]!] ?? "The limit is"} ${limit.bound}.` : message || code
}
if (result.refusal) console.log("Refused:", await onScreen(result.refusal.code).catch(() => result.refusal!.code))
else console.log("Recorded:", reference, result.receiptHash)
console.log(response.status, JSON.stringify(result, null, 2))
