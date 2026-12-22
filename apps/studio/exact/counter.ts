import * as Schema from "effect/Schema"
import { counterOf, type CounterPart, type CounterStep, type GeneratedCounter } from "./counter-model.ts"
import { apart, localeText, Missing, openWork, readsRight, type OpenWork } from "./decide.ts"
import { seededTone, type IdentityMark } from "./identity.ts"
import { installedAction } from "./installed.ts"
import { localInstant } from "./record-model.ts"
import { decodeStrict } from "./studio-schema.ts"
import { currencyDigits, digest, minorUnits, money, recordInitials, type CellRow, type WorkAdapter } from "./work-items.ts"
import { readRows, type Send } from "./work-session.ts"

const Text = Schema.String, Whole = Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))
const Line = Schema.Struct({ id: Text, item: Text, name: Text, nameAr: Text, price: Whole, quantity: Whole, amount: Whole, returned: Whole })
const Sale = Schema.Struct({ id: Text, ref: Text, version: Whole, stage: Schema.Literals(["open", "held", "paid"]), mine: Schema.Boolean, units: Whole, subtotal: Whole, discount: Whole, discountAmount: Whole, total: Whole,
  asked: Whole, approval: Schema.Literals(["none", "waiting", "approved", "declined"]), method: Schema.Literals(["none", "cash", "card"]), received: Whole, change: Whole, refunded: Whole, limit: Whole, opened: Text, paid: Text })
const Book = Schema.Struct({
  till: Text, part: Schema.Literals(["sale", "held", "returns", "today"]), can: Schema.Array(Text), currency: Text, limit: Whole,
  store: Text, storeCode: Text, storeName: Text, storeNameAr: Text, member: Text, shown: Text, asked: Text, full: Schema.Boolean,
  goods: Schema.Array(Schema.Struct({ id: Text, code: Text, barcode: Text, name: Text, nameAr: Text, category: Text, price: Whole, shelf: Text, place: Text, here: Whole, elsewhere: Whole })),
  sales: Schema.Array(Sale), lines: Schema.Array(Line),
})
type Book = typeof Book.Type
type Sale = typeof Sale.Type

const AskSchema = Schema.Struct({
  search: Schema.String.check(Schema.isMaxLength(120)), category: Schema.String.check(Schema.isMaxLength(160)),
  percent: Schema.String.check(Schema.isMaxLength(3)), reason: Schema.String.check(Schema.isMaxLength(300)),
  method: Schema.Literals(["cash", "card"]), received: Schema.String.check(Schema.isMaxLength(16)), why: Schema.Literals(["changed_mind", "wrong_size", "faulty", "other"]), locale: localeText,
})
type Ask = typeof AskSchema.Type

export type CounterGood = { id: string; name: string; price: string; mark: IdentityMark; here: number; elsewhere: number; place: string; taken: number; open: boolean }
export type CounterLine = { id: string; item: string; name: string; price: string; quantity: number; amount: string; returned: number; left: number; more: boolean }
export type CounterSale = { id: string; ref: string; stage: string; units: number; subtotal: string; discount: number; discountAmount: string; total: string; asked: number; approval: string; method: string; received: string; change: string; refunded: string; when: string; mine: boolean }
export type CounterView = {
  state: "ready" | "missing"; part: CounterPart; store: string; goods: CounterGood[]; found: number; categories: { id: string; label: string }[]; exact: string
  sale: CounterSale; lines: CounterLine[]; sales: CounterSale[]; full: boolean; limit: number; can: string[]; notes: { id: string; label: string }[]
  due: string; back: string; enough: boolean; count: number; taken: string; refunded: string; percentOk: boolean; over: boolean; sought: string; missing: boolean
}
export type CounterResult = { status: string; step: string; receipt: string; code: string; rule: string; sale: string; limit: number }

const blankSale = (): CounterSale => ({ id: "", ref: "", stage: "", units: 0, subtotal: "", discount: 0, discountAmount: "", total: "", asked: 0, approval: "none", method: "none", received: "", change: "", refunded: "", when: "", mine: true })
const blank = (): CounterView => ({ state: "missing", part: "sale", store: "", goods: [], found: 0, categories: [], exact: "", sale: blankSale(), lines: [], sales: [], full: false, limit: 0, can: [], notes: [], due: "", back: "", enough: false, count: 0, taken: "", refunded: "", percentOk: false, over: false, sought: "", missing: false })

const wordOf = (row: CellRow, key: string) => {
  const value = row.values[key] ?? ""
  if (typeof value !== "string") throw Error("Invalid counter text")
  return value
}
const countOf = (row: CellRow, key: string) => {
  const value = row.values[key]
  if (!Number.isSafeInteger(value) || Number(value) < 0) throw Error("Invalid counter number")
  return Number(value)
}
const cashOf = (row: CellRow, key: string, currency: string) => {
  const value = minorUnits(row.values[key], currency)
  if (value === undefined || value < 0n || value > BigInt(Number.MAX_SAFE_INTEGER)) throw Error("Invalid counter amount")
  return Number(value)
}
const decimal = (minor: number, currency: string) => {
  const digits = currencyDigits(currency), text = String(minor).padStart(digits + 1, "0")
  return digits ? text.slice(0, -digits) + "." + text.slice(-digits) : text
}

const saleOf = (row: CellRow, actor: string, currency: string): Sale => decodeStrict(Sale, { id: row.id, ref: wordOf(row, "sale_ref"), version: row.version, stage: wordOf(row, "stage"), mine: wordOf(row, "seller") === actor,
  units: countOf(row, "units"), subtotal: cashOf(row, "subtotal", currency), discount: countOf(row, "discount"), discountAmount: cashOf(row, "discount_amount", currency), total: cashOf(row, "total", currency),
  asked: countOf(row, "asked_discount"), approval: wordOf(row, "approval"), method: wordOf(row, "method"), received: cashOf(row, "received", currency), change: cashOf(row, "change", currency), refunded: cashOf(row, "refunded", currency),
  limit: countOf(row, "discount_limit"), opened: wordOf(row, "opened_at"), paid: wordOf(row, "paid_at") })

const pageKey = (page: string) => { const at = page.indexOf("@"); return at < 0 ? { page, shown: "" } : { page: page.slice(0, at), shown: page.slice(at + 1) } }

async function bookOf(open: OpenWork, key: string): Promise<{ counter: GeneratedCounter; book: Book }> {
  const { page, shown } = pageKey(key), found = counterOf(open.active.counters, page)
  if (!found) throw Error("Counter unavailable")
  const { counter, part } = found, { active, get } = open, scope = active.org + "/" + active.env
  const rows = async (type: string, where: Record<string, string>, latest = "") => {
    const read = await readRows(get, scope, type, undefined, false, { where, latest })
    if (read.rows.length === 0 && read.incomplete) throw new Missing("hidden")
    return read
  }
  const member = (await rows(counter.member, { principal: active.actor })).rows.find(row => row.values.active === true)
  if (!member) throw new Missing("member")
  const code = wordOf(member, "store_code"), store = (await rows(counter.store, { code })).rows[0]
  if (!store) throw new Missing("store")
  const currency = wordOf(store, "currency"), own = { store_code: code, seller: active.actor }
  const [items, shelves, sales] = await Promise.all([part === "sale" ? rows(counter.item, {}) : null, part === "sale" ? rows(counter.shelf, {}) : null,
    part === "sale" ? rows(counter.sale, { ...own, stage: "open" }) : part === "held" ? rows(counter.sale, { store_code: code, stage: "held" }) : part === "returns" && shown ? rows(counter.sale, { store_code: code, sale_ref: shown }) :
      rows(counter.sale, part === "today" ? { ...own, stage: "paid" } : { store_code: code, stage: "paid" }, "opened_at")])
  const listed = sales!.rows.map(row => saleOf(row, active.actor, currency)).filter(sale => part !== "returns" || sale.stage === "paid")
  const picked = part === "sale" ? shown ? (await rows(counter.sale, { store_code: code, sale_ref: shown })).rows.map(row => saleOf(row, active.actor, currency))[0] : [...listed].sort((a, b) => b.units - a.units || b.opened.localeCompare(a.opened))[0] : shown ? listed[0] : undefined
  const lines = picked ? (await rows(counter.line, { sale_ref: picked.ref })).rows : []
  const stock = new Map<string, CellRow[]>()
  for (const row of shelves?.rows ?? []) stock.set(wordOf(row, "item_code"), [...stock.get(wordOf(row, "item_code")) ?? [], row])
  return { counter, book: {
    till: counter.id, part, can: counter.can, currency, limit: countOf(store, "discount_limit"), store: store.id, storeCode: code, storeName: wordOf(store, "name"), storeNameAr: wordOf(store, "name_ar"), member: member.id, shown: picked?.ref ?? "", asked: shown, full: sales!.incomplete,
    goods: (items?.rows ?? []).filter(row => row.values.active === true && row.values.currency === currency).flatMap(row => {
      const placed = stock.get(wordOf(row, "code")) ?? [], here = placed.find(shelf => shelf.values.store_code === code)
      return here ? [{ id: row.id, code: wordOf(row, "code"), barcode: wordOf(row, "barcode"), name: wordOf(row, "name"), nameAr: wordOf(row, "name_ar"), category: wordOf(row, "category"), price: cashOf(row, "price", currency),
        shelf: here.id, place: wordOf(here, "place"), here: countOf(here, "units"), elsewhere: placed.filter(shelf => shelf !== here).reduce((sum, shelf) => sum + countOf(shelf, "units"), 0) }] : []
    }).sort((a, b) => a.category.localeCompare(b.category) || a.name.localeCompare(b.name)),
    sales: picked && !listed.some(sale => sale.id === picked.id) ? [picked, ...listed] : listed,
    lines: lines.map(row => ({ id: row.id, item: wordOf(row, "item_code"), name: wordOf(row, "item_name"), nameAr: wordOf(row, "item_name_ar"), price: cashOf(row, "price", currency), quantity: countOf(row, "quantity"), amount: cashOf(row, "amount", currency), returned: countOf(row, "returned") })),
  } }
}

export const isCounter = (facts: unknown) => typeof facts === "string" && facts.startsWith('{"till":')
export const counterFacts = async (open: OpenWork, page: string) => JSON.stringify((await bookOf(open, page)).book)
const readBook = (text: string): Book => decodeStrict(Book, JSON.parse(text))
export const isCounterPage = (open: OpenWork, page: string) => counterOf(open.active.counters, pageKey(page).page) !== null

const plain = (text: string) => text.normalize("NFKD").replace(/[\u0300-\u036f\u064b-\u0652]/g, "").toLowerCase().trim()
const percentOf = (text: string) => /^(100|[1-9]?\d)$/.test(text.trim()) ? Number(text.trim()) : null
const day = (instant: string) => { const at = new Date(instant); return at.getFullYear() + "-" + at.getMonth() + "-" + at.getDate() }

export function previewCounter(text: string, raw: unknown): CounterView {
  const ask = decodeStrict(AskSchema, raw)
  if (!text) return blank()
  const book = readBook(text), arabic = readsRight(ask.locale), cash = (minor: number) => apart(money(minor, book.currency), ask.locale), name = (en: string, ar: string) => arabic && ar ? ar : en
  const today = day(new Date().toISOString())
  const say = (sale: Sale): CounterSale => ({ id: sale.id, ref: sale.ref, stage: sale.stage, units: sale.units, subtotal: cash(sale.subtotal), discount: sale.discount, discountAmount: cash(sale.discountAmount), total: cash(sale.total), asked: sale.asked, approval: sale.approval,
    method: sale.method, received: cash(sale.received), change: cash(sale.change), refunded: sale.refunded ? cash(sale.refunded) : "", when: localInstant(sale.paid || sale.opened, ask.locale), mine: sale.mine })
  const chosen = book.sales.find(sale => sale.ref === book.shown), total = chosen?.total ?? 0, words = plain(ask.search).split(/\s+/).filter(Boolean)
  const inBasket = new Map(chosen?.stage === "open" ? book.lines.map(line => [line.item, line.quantity] as const) : [])
  const shown = book.goods.filter(good => (!ask.category || good.category === ask.category) && words.every(word => plain([good.name, good.nameAr, good.barcode, good.code, good.category].join(" ")).includes(word)))
  const free = !!chosen && chosen.stage === "open" && chosen.approval !== "waiting" && chosen.approval !== "approved", stock = new Map(book.goods.map(good => [good.code, good.here]))
  const given = ask.method === "card" ? total : ask.received.trim() ? minorUnits(ask.received.trim().replaceAll(",", ""), book.currency) : undefined, received = given === undefined || given === null ? null : Number(given)
  const percent = percentOf(ask.percent), listed = book.part === "today" ? book.sales.filter(sale => day(sale.paid) === today) : book.sales
  const unit = 10 ** currencyDigits(book.currency), rounds = total ? [...new Set([total, ...[5, 10, 20, 50, 100].map(step => Math.ceil(total / (step * unit)) * step * unit)])].slice(0, 4) : []
  return {
    state: "ready", part: book.part, store: name(book.storeName, book.storeNameAr), found: shown.length, exact: book.goods.find(good => good.barcode === ask.search.trim())?.id ?? "",
    goods: shown.slice(0, 120).map(good => ({ id: good.id, name: name(good.name, good.nameAr), price: cash(good.price), here: good.here, elsewhere: good.elsewhere, place: good.place, taken: inBasket.get(good.code) ?? 0, open: good.here > 0,
      mark: { shape: "square", picture: "", initials: recordInitials(good.name), icon: "package", tone: seededTone(good.code) } })),
    categories: [...new Set(book.goods.map(good => good.category))].map(id => ({ id, label: id })),
    sale: chosen ? say(chosen) : { ...blankSale(), total: cash(0), subtotal: cash(0) }, sales: listed.map(say), full: book.full, limit: chosen?.limit ?? book.limit, can: [...book.can],
    lines: book.lines.filter(line => line.quantity > 0).map(line => ({ id: line.id, item: line.item, name: name(line.name, line.nameAr), price: cash(line.price), quantity: line.quantity, amount: cash(line.amount), returned: line.returned, left: line.quantity - line.returned, more: free && (stock.get(line.item) ?? 0) > 0 })),
    notes: rounds.map(minor => ({ id: decimal(minor, book.currency), label: cash(minor) })), due: cash(total), back: received !== null && received > total ? cash(received - total) : "", enough: received !== null && received >= total,
    count: listed.length, taken: cash(listed.reduce((sum, sale) => sum + sale.total, 0)), refunded: cash(listed.reduce((sum, sale) => sum + sale.refunded, 0)),
    percentOk: percent !== null, over: percent !== null && percent > (chosen?.limit ?? book.limit), sought: book.asked, missing: book.asked !== "" && !chosen,
  }
}

const saleState = ({ sales, lines, shown }: Book) => JSON.stringify([sales.find(sale => sale.ref === shown) ?? null, lines])
const letters = (size: number) => Array.from(crypto.getRandomValues(new Uint8Array(size)), byte => "ACDEFGHJKLMNPQRTUVWXYZ2346789"[byte % 29]).join("")

type Task = { step: CounterStep; ids: Record<string, string>; input: Record<string, string | number> }

function taskFor(book: Book, ask: Ask, step: string, target: string): Task {
  const sale = book.sales.find(item => item.ref === book.shown), ids = { sale: sale?.id ?? "" }
  if (step === "resume") return { step, ids: { sale: target, member: book.member }, input: {} }
  if (!sale) throw Error("No sale is open")
  if (step === "add") {
    const good = book.goods.find(item => item.id === target || item.code === target)
    if (!good) throw Error("Item unavailable")
    const line = book.lines.find(item => item.item === good.code)
    if (line) return { step: "change", ids: { ...ids, line: line.id, shelf: good.shelf }, input: { quantity: line.quantity + 1 } }
    const ref = sale.ref + "-" + good.code
    return { step, ids: { ...ids, item: good.id, shelf: good.shelf, line: ref }, input: { line_ref: ref, quantity: 1 } }
  }
  if (step === "less" || step === "remove") {
    const line = book.lines.find(item => item.id === target), good = book.goods.find(item => item.code === line?.item)
    if (!line || !good) throw Error("Line unavailable")
    return { step: "change", ids: { ...ids, line: line.id, shelf: good.shelf }, input: { quantity: step === "remove" ? 0 : line.quantity - 1 } }
  }
  if (step === "discount" || step === "ask") {
    const percent = percentOf(ask.percent)
    if (percent === null) throw Error("Invalid percent")
    return { step, ids, input: step === "ask" ? { percent, reason: ask.reason.trim() } : { percent } }
  }
  if (step === "clear") return { step: "discount", ids, input: { percent: 0 } }
  if (step === "pay") {
    const received = ask.method === "card" ? BigInt(sale.total) : minorUnits(ask.received.trim().replaceAll(",", ""), book.currency)
    if (received === undefined || received < 0n || received > BigInt(Number.MAX_SAFE_INTEGER)) throw Error("Invalid amount")
    return { step, ids, input: { method: ask.method, received: decimal(Number(received), book.currency) } }
  }
  if (step === "withdraw" || step === "hold") return { step, ids, input: {} }
  throw Error("Unknown step")
}

const ruleOf = (text: string) => text.slice(text.lastIndexOf(".") + 1)

export async function actOnCounter(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, facts: string, raw: unknown, step: string, target: string): Promise<CounterResult> {
  const ask = decodeStrict(AskSchema, raw), before = readBook(facts)
  const answered = (status: string, more: Partial<CounterResult> = {}): CounterResult => ({ status, step, receipt: "", code: "", rule: "", sale: before.shown, limit: before.limit, ...more })
  let started = false
  try {
    const open = await openWork(send, adapters, pin, ask.locale)
    const submit: Send = (path, init) => { started = true; return open.request(path, init) }
    let { counter, book } = await bookOf(open, page)
    const perform = async (task: Task) => {
      if (!counter.can.includes(task.step)) return answered("denied")
      const seen = book.sales.find(sale => sale.id === task.ids.sale)
      const result = await installedAction(submit, counter.actions[task.step], task.ids, task.input, await digest([counter.actions[task.step], task.ids, task.input, seen?.version ?? 0, book.lines]))
      if (result.kind === "committed") return answered("confirmed", { receipt: result.receipt, sale: seen?.ref ?? "" })
      if (result.kind === "unknown") return answered("unknown", { code: result.code })
      if (/snapshot_moved|\.stale/.test(result.code)) return answered("stale", { code: result.code })
      if (result.code === "action.permission_denied" || result.code.startsWith("authz.")) return answered("denied", { code: result.code })
      return answered("refused", { code: result.code, rule: ruleOf(result.code), limit: seen?.limit ?? book.limit })
    }
    if (step === "giveBack") {
      const sale = book.sales.find(item => item.ref === book.shown), line = book.lines.find(item => item.id === target)
      if (!sale || !line) return answered("stale")
      const shelf = (await readRows(open.get, open.active.org + "/" + open.active.env, counter.shelf, undefined, false, { where: { store_code: book.storeCode, item_code: line.item }, latest: "" })).rows[0]
      if (!shelf) return answered("stale")
      const ref = sale.ref + "-R" + (line.returned + 1) + "-" + line.item
      return await perform({ step, ids: { sale: sale.id, line: line.id, shelf: shelf.id, member: book.member, returned: ref }, input: { return_ref: ref, quantity: 1, reason: ask.why } })
    }
    if (step === "add" && !book.shown) {
      const ref = new Date().toISOString().slice(2, 10).replaceAll("-", "") + "-" + letters(4)
      const begun = await perform({ step: "start", ids: { store: book.store, member: book.member, sale: ref }, input: { sale_ref: ref } })
      if (begun.status !== "confirmed") return begun
      book = (await bookOf(open, page)).book
    } else if (["pay", "discount", "ask", "hold", "clear"].includes(step) && saleState(book) !== saleState(before)) return answered("stale")
    return await perform(taskFor(book, ask, step, target))
  } catch (error) {
    return answered(error instanceof Missing ? "stale" : started ? "unknown" : "failed")
  }
}
