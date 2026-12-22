import { adapters, studioIdentity } from "../exact/operations.ts"
import { loadQueue, prepareStep } from "../exact/work-actions.ts"
import { engine, member } from "./session.ts"
import { company, orderPage, people, suppliers } from "./story.ts"

const { url = "http://127.0.0.1:8791", as = "sam", supplier = suppliers[0]!.reference, product = "Olive oil 1 L", ...typed } = Object.fromEntries(process.argv.slice(2).map(part => {
  const at = part.indexOf("=")
  if (at < 1) throw Error("Usage: bun demo/order.ts units=8000 cost=5.46 [price=6.00] [ordered=2026-12-24] [promised=2027-01-03] [number=PO-900] [supplier=SUP-1] [as=sam] [url=http://127.0.0.1:8791]")
  return [part.slice(0, at), part.slice(at + 1)]
}))
const given = (text: string): unknown => { try { return JSON.parse(text) } catch { return text } }
const amount = (text: string) => /^-?\d+(\.\d{1,2})?$/.test(text) ? text.replace(/^(-?\d+)\.?(\d*)$/, (_, whole: string, part: string) => whole + "." + part.padEnd(2, "0")) : text
const now = Date.now(), date = (days: number) => new Date(now + days * 86_400_000).toISOString().slice(0, 10)
const reference = typed.number ?? "PO-" + now, key = typed.key ?? "order-" + now
const entered = { reference, product, units: typed.units ?? "1200", unit_cost: amount(typed.cost ?? "5.46"), unit_price: amount(typed.price ?? "6.00"),
  ordered_on: typed.ordered ?? date(0), promised_on: typed.promised ?? date(10) }
const person = await member(url, as)
const send = await engine(person)
const submit = () => send("/v2/actions/supply.new_order", { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({
  ids: { supplier, record: reference, event: "event-" + reference }, idempotencyKey: key, input: { ...entered, currency: company.currency, units: given(entered.units) } }) })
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
const bounds: Record<string, string> = { least: "The least allowed is", latest: "The latest allowed is", earliest: "The earliest allowed is" }
async function onScreen(code: string) {
  if (code === "action.permission_denied") return `${people.find(person => person.id === as)?.name ?? as} is not allowed to start a new order.`
  const { stamp } = await loadQueue(person, adapters, orderPage, pin, "", "", 0, "all")
  const { limit, message } = await prepareStep(person, adapters, orderPage, pin, "", "supply-new_order", { value: "", answers: Object.entries({ ...entered, x_ref_supplier: supplier }).map(([key, value]) => ({ key, value })) }, stamp)
  return limit.name ? `${limit.name} would be ${limit.value}. ${bounds[limit.kind.split("-")[0]!] ?? "The limit is"} ${limit.bound}.` : message || code
}
if (result.refusal) console.log("Refused:", await onScreen(result.refusal.code).catch(() => result.refusal!.code))
else console.log("Recorded:", reference, result.receiptHash)
console.log(status, JSON.stringify(result, null, 2))
