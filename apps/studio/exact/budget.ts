import * as Schema from "effect/Schema"
import { aheadOf, changed, forecastLine, resultOf, stepsBetween, type BudgetLine, type LineForecast } from "./budget-plan.ts"
import { namesRevision, type BudgetStep, type GeneratedBudget } from "./budget-model.ts"
import { chartData, type ChartData } from "./chart.ts"
import { explainBudget, unexplained, type Explanation } from "./explain.ts"
import { arabic, assignFacts } from "./assign.ts"
import { basisOf, halted, localeText, Missing, openWork, refusalText, type OpenWork, type PlanBase } from "./decide.ts"
import { installedAction } from "./installed.ts"
import { apart, localDayOf, localInstant } from "./record-model.ts"
import { decodeStrict } from "./studio-schema.ts"
import { currencyDigits, digest, isCurrency, minorUnits, money, samePerson, type CellRow, type WorkAdapter } from "./work-items.ts"
import { readRows, record, type Send } from "./work-session.ts"

const Minor = Schema.String.check(Schema.isPattern(/^\d{1,18}$/))
const Book = Schema.Struct({
  currency: Schema.String,
  lines: Schema.Array(Schema.Struct({ line: Schema.String, label: Schema.String, labelAr: Schema.String, position: Schema.Int, income: Schema.Boolean,
    months: Schema.Array(Schema.Struct({ id: Schema.String, month: Schema.String, budget: Minor, closed: Schema.Boolean, actual: Minor })) })),
  versions: Schema.Array(Schema.Struct({ id: Schema.String, name: Schema.String, nameAr: Schema.String, position: Schema.Int, stage: Schema.String, locked: Schema.Boolean, by: Schema.String, at: Schema.String, revision: Schema.Int, worked: Schema.Boolean })),
  assumptions: Schema.Array(Schema.Struct({ id: Schema.String, version: Schema.String, line: Schema.String, base: Minor, change: Schema.Int, low: Schema.Int, high: Schema.Int, forecast: Minor })),
  notes: Schema.Array(Schema.Struct({ id: Schema.String, version: Schema.String, text: Schema.String, by: Schema.String, at: Schema.String })),
  names: Schema.Record(Schema.String, Schema.String),
  pages: Schema.Struct({ lines: Schema.String, assumptions: Schema.String }),
  can: Schema.Array(Schema.String), actor: Schema.String, today: Schema.String,
})
type Book = typeof Book.Type
const AskSchema = Schema.Struct({
  version: Schema.String.check(Schema.isMaxLength(200)), against: Schema.String.check(Schema.isMaxLength(200)), line: Schema.String.check(Schema.isMaxLength(200)),
  changes: Schema.Array(Schema.Struct({ page: Schema.String.check(Schema.isMaxLength(200)), version: Schema.String.check(Schema.isMaxLength(200)), line: Schema.String, text: Schema.String.check(Schema.isMaxLength(12)) })).check(Schema.isMaxLength(144)),
  words: Schema.Struct({ budget: Schema.String.check(Schema.isMaxLength(80)), result: Schema.String.check(Schema.isMaxLength(80)) }),
  why: Schema.Struct({ open: Schema.Boolean, line: Schema.String.check(Schema.isMaxLength(200)), month: Schema.String.check(Schema.isMaxLength(40)) }),
  locale: localeText,
})
type Ask = typeof AskSchema.Type

export type BudgetVersion = { id: string; name: string; stage: string; locked: boolean; chosen: boolean }
export type BudgetRow = { line: string; label: string; kind: "income" | "cost" | "result"; soFar: string; ahead: string; year: string; budget: string; gap: string; side: number; share: string; exact: string; tone: "good" | "bad" | ""; picked: boolean }
export type BudgetSlider = { line: string; label: string; income: boolean; change: number; low: number; high: number; text: string; shown: string; ahead: string; effect: string; helps: string; dirty: boolean; bad: boolean }
export type BudgetView = {
  state: "ready" | "missing"; version: string; name: string; stage: string; locked: boolean; by: string; when: string; currency: string; closed: number; open: number
  versions: BudgetVersion[]; rows: BudgetRow[]; sliders: BudgetSlider[]; dirty: number; bad: boolean
  year: string; budget: string; gap: string; gapSide: number; exact: string; closedGap: string; closedSide: number; openGap: string; openSide: number; line: string; lineLabel: string; against: string; difference: string; differenceSide: number
  chart: ChartData; steps: ChartData; notes: { id: string; text: string; by: string; when: string }[]
  canSet: boolean; still: boolean; canLock: boolean; canUnlock: boolean; canSend: boolean; canApprove: boolean; canReturn: boolean; canNote: boolean; needsOther: boolean; why: Explanation
}
export type BudgetResult = { status: string; receipt: string; code: string; message: string; step: string; saved: number; attempt: string }

const limits = { months: 36, lines: 24, versions: 6 }
const readText = (row: CellRow, key: string) => {
  const value = row.values[key]
  if (typeof value !== "string" || !value) throw Error("Invalid plan text")
  return value
}
const readWhole = (row: CellRow, key: string) => {
  const value = row.values[key]
  if (!Number.isSafeInteger(value)) throw Error("Invalid plan number")
  return Number(value)
}
const readFlag = (row: CellRow, key: string) => {
  const value = row.values[key]
  if (typeof value !== "boolean") throw Error("Invalid plan flag")
  return value
}

async function bookOf(open: OpenWork, page: string) {
  const { active, send, get } = open
  const plan = active.budgets.find(item => item.id === page)
  if (!plan) throw Error("Plan unavailable")
  const scope = active.org + "/" + active.env
  const [lineRows, versionRows, assumptionRows, noteRows] = await Promise.all([plan.lines, plan.versions, plan.assumptions, plan.notes].map(part => readRows(get, scope, part.object)))
  if ([lineRows, versionRows, assumptionRows].some(read => read!.incomplete)) throw new Missing("hidden")
  if (!lineRows!.rows.length) throw new Missing("lines")
  if (!versionRows!.rows.length) throw new Missing("versions")
  const currency = lineRows!.rows[0]!.values[plan.lines.currency]
  if (!isCurrency(currency) || [...lineRows!.rows.map(row => row.values[plan.lines.currency]), ...assumptionRows!.rows.map(row => row.values[plan.assumptions.currency])].some(item => item !== currency))
    throw new Missing("currency")
  const cash = (row: CellRow, key: string) => {
    const value = minorUnits(row.values[key], currency)
    if (value === undefined || value < 0n) throw Error("Invalid plan amount")
    return String(value)
  }
  const lines = new Map<string, { line: string; label: string; labelAr: string; position: number; income: boolean; months: { id: string; month: string; budget: string; closed: boolean; actual: string }[] }>()
  for (const row of lineRows!.rows) {
    const line = readText(row, plan.lines.line), found = lines.get(line)
    const item = found ?? { line, label: readText(row, plan.lines.label), labelAr: maybeText(row, plan.lines.label_ar), position: readWhole(row, plan.lines.position), income: readFlag(row, plan.lines.income), months: [] }
    if (item.income !== readFlag(row, plan.lines.income)) throw new Missing("months")
    item.months.push({ id: row.id, month: readText(row, plan.lines.month), budget: cash(row, plan.lines.budget), closed: readFlag(row, plan.lines.closed), actual: cash(row, plan.lines.actual) })
    lines.set(line, item)
  }
  const ordered = [...lines.values()].sort((a, b) => a.position - b.position)
  for (const line of ordered) line.months.sort((a, b) => a.month < b.month ? -1 : 1)
  const calendar = JSON.stringify(ordered[0]!.months.map(month => [month.month, month.closed]))
  if (ordered.length > limits.lines || ordered[0]!.months.length > limits.months || ordered.some(line => JSON.stringify(line.months.map(month => [month.month, month.closed])) !== calendar) ||
    ordered[0]!.months.some((month, at, all) => month.closed && at > 0 && !all[at - 1]!.closed)) throw new Missing("months")
  const versions = versionRows!.rows.map(row => ({ id: row.id, name: readText(row, plan.versions.name), nameAr: maybeText(row, plan.versions.name_ar), position: readWhole(row, plan.versions.position), stage: readText(row, plan.versions.stage),
    locked: readFlag(row, plan.versions.locked), by: readText(row, plan.versions.by), at: readText(row, plan.versions.at), revision: plan.versions.revision === undefined ? 0 : readWhole(row, plan.versions.revision), worked: plan.workers.some(key => samePerson(row.values[key], active.actor)) })).sort((a, b) => a.position - b.position)
  if (versions.length > limits.versions) throw new Missing("versions")
  const assumptions = assumptionRows!.rows.map(row => ({ id: row.id, version: readText(row, plan.assumptions.version), line: readText(row, plan.assumptions.line), base: cash(row, plan.assumptions.base),
    change: readWhole(row, plan.assumptions.change), low: readWhole(row, plan.assumptions.low), high: readWhole(row, plan.assumptions.high), forecast: cash(row, plan.assumptions.forecast) }))
    .sort((a, b) => a.id < b.id ? -1 : 1)
  const notes = noteRows!.rows.map(row => ({ id: row.id, version: readText(row, plan.notes.version), text: readText(row, plan.notes.text), by: readText(row, plan.notes.by), at: readText(row, plan.notes.at) }))
    .sort((a, b) => a.at < b.at ? 1 : a.at > b.at ? -1 : a.id < b.id ? -1 : 1)
  const people = [...new Set([...versions, ...notes].map(item => item.by))].filter(id => /^user:[^\s]{1,250}$/.test(id)).sort().slice(0, 40)
  const names = await send("/api/work/people?" + people.map(id => "id=" + encodeURIComponent(id)).join("&"), { cache: "no-store", credentials: "same-origin", redirect: "error",
    headers: { "x-norn-session": active.session, "x-norn-revision": active.revision } }).then(async response => {
    const value: unknown = response.ok ? await response.json() : null
    if (!record(value) || !record(value.names)) return {}
    return Object.fromEntries(Object.entries(value.names).filter((entry): entry is [string, string] => typeof entry[1] === "string"))
  }).catch(() => ({}))
  const pageOf = (object: string) => active.pages.find(item => item.source === object)?.id ?? ""
  const book: Book = { currency, lines: ordered, versions, assumptions, notes, names, pages: { lines: pageOf(plan.lines.object), assumptions: pageOf(plan.assumptions.object) }, can: plan.can, actor: active.actor, today: localDayOf(active.clock?.asOf ?? new Date().toISOString()) }
  for (const version of versions) for (const line of linesOf(book)) {
    const own = assumptions.filter(item => item.version === version.name && item.line === line.line)
    if (own.length !== 1) throw new Missing("assumptions")
    if (BigInt(own[0]!.base) !== aheadOf(line)) throw new Missing("moved")
    if (changed(BigInt(own[0]!.base), own[0]!.change) !== BigInt(own[0]!.forecast)) throw Error("The saved forecast does not match its assumption")
  }
  return { ...open, plan, book }
}

const maybeText = (row: CellRow, key: string | undefined) => typeof row.values[key ?? ""] === "string" ? String(row.values[key ?? ""]) : ""
const linesOf = (book: Book, local = false): BudgetLine[] => book.lines.map(({ labelAr, ...line }) => ({ ...line, label: local && labelAr || line.label, months: line.months.map(month => ({ ...month, budget: BigInt(month.budget), actual: BigInt(month.actual) })) }))
const readBook = (text: string): Book => decodeStrict(Book, JSON.parse(text))

function percentOf(text: string): number | undefined {
  const parts = /^([+\-−]?)(\d{1,3})(?:\.(\d{1,2}))?%?$/.exec(text.trim())
  if (!parts) return undefined
  const size = Number(parts[2]) * 100 + Number((parts[3] ?? "").padEnd(2, "0") || 0)
  return parts[1] === "" || parts[1] === "+" ? size : size === 0 ? 0 : -size
}
const percentText = (change: number) => (change < 0 ? "-" : "") + String(Math.abs(change) / 100)
const percentShown = (change: number) => (change > 0 ? "+" : change < 0 ? "−" : "") + Math.abs(change) / 100 + "%"

function assumed(book: Book, version: Book["versions"][number], asked: Ask["changes"]) {
  return book.lines.map(line => {
    const own = book.assumptions.find(item => item.version === version.name && item.line === line.line)!
    const typed = asked.find(item => item.version === version.id && item.line === line.line), entered = typed ? percentOf(typed.text) : own.change
    const bad = entered === undefined || entered < own.low || entered > own.high
    return { ...own, typed: typed?.text, bad, next: bad ? own.change : entered }
  })
}

function shareText(gap: bigint, budget: bigint) {
  if (budget === 0n || gap === 0n) return ""
  const size = budget < 0n ? -budget : budget, tenths = ((gap < 0n ? -gap : gap) * 2000n + size) / (size * 2n)
  return tenths / 10n + "." + tenths % 10n + "%"
}

function todayAt(book: Book) {
  const months = book.lines[0]!.months.map(month => month.month), at = months.findLastIndex(month => month <= book.today)
  if (at < 0) return {}
  const start = Date.parse(months[at]! + "T00:00:00Z"), next = new Date(start)
  next.setUTCMonth(next.getUTCMonth() + 1)
  const part = (Date.parse(book.today + "T00:00:00Z") - start) / (next.getTime() - start)
  return part < 1 ? { now: Math.round((at + part) * 10000 / months.length) / 100 } : {}
}

export function previewBudget(text: string, raw: unknown): BudgetView {
  const ask = decodeStrict(AskSchema, raw)
  if (!text) return blankBudget()
  const book = readBook(text), local = arabic(ask.locale), lines = linesOf(book, local), { currency } = book
  const titled = (item: Book["versions"][number]) => local && item.nameAr || item.name
  const version = book.versions.find(item => item.id === ask.version) ?? book.versions[0]!
  const chosen = assumed(book, version, version.stage === "draft" && !version.locked ? ask.changes : [])
  const forecasts = lines.map((line, at) => forecastLine(line, chosen[at]!.next)), result = resultOf(lines, forecasts)
  const unit = 10n ** BigInt(currencyDigits(currency)), size = (value: bigint) => value < 0n ? -value : value, side = (value: bigint) => value > 0n ? 1 : value < 0n ? -1 : 0
  const cash = (value: bigint) => apart(money((size(value) * 2n + unit) / (unit * 2n) * unit * (value < 0n ? -1n : 1n), currency).replace(/\.0+$/, ""), ask.locale)
  const row = (line: string, label: string, kind: BudgetRow["kind"], item: { soFar: bigint; ahead: bigint; year: bigint; budget: bigint }): BudgetRow => {
    const gap = item.year - item.budget, helps = kind === "cost" ? -gap : gap
    return { line, label, kind, soFar: cash(item.soFar), ahead: cash(item.ahead), year: cash(item.year), budget: cash(item.budget), gap: cash(size(gap)), side: side(gap), share: apart(shareText(gap, item.budget), ask.locale), exact: money(item.year, currency),
      tone: helps > 0n ? "good" : helps < 0n ? "bad" : "", picked: ask.line === line }
  }
  const at = lines.findIndex(line => line.line === ask.line), shown = at < 0 ? result : forecasts[at]!
  const longMonth = new Intl.DateTimeFormat(ask.locale, { month: "long", year: "numeric", timeZone: "UTC" })
  const scale = 10 ** currencyDigits(currency), monthName = new Intl.DateTimeFormat(ask.locale, { month: "short", timeZone: "UTC" })
  const plain = (value: bigint | null) => value === null ? null : Number(value) / scale
  const nameMonth = (month: string, long: boolean) => (long ? longMonth : monthName).format(new Date(month + "T00:00:00Z"))
  const monthly = (item: LineForecast, at = -1) => chartData({ kind: "line", at, format: { style: "currency", currency, digits: 0 },
    series: [{ id: "actual", label: "Actual", tone: "indigo" }, { id: "forecast", label: "Forecast", tone: "violet", hollow: true, joins: "actual" }, { id: "budget", label: "Budget", tone: "neutral" }], totals: false, ...todayAt(book),
    points: item.months.map(month => ({ id: month.month, label: nameMonth(month.month, false), values: [plain(month.actual), plain(month.forecast), plain(month.budget)] })) })
  const other = book.versions.find(item => item.id === ask.against && item.id !== version.id)
  const before = other ? assumed(book, other, []).map((item, i) => forecastLine(lines[i]!, item.next).year) : forecasts.map(item => item.budget)
  const steps = stepsBetween(lines, before, forecasts.map(item => item.year)), difference = steps.reduce((sum, step) => sum + step.value, 0n)
  const waterfall = chartData({ kind: "waterfall", format: { style: "currency", currency }, digits: currencyDigits(currency), tones: ["emerald", "rose"], start: { id: "@start", label: other ? titled(other) : ask.words.budget, value: Number(resultOf(lines, forecasts).year - difference) },
    steps: steps.map(step => ({ id: step.line, label: step.label, value: Number(step.value) })), end: { id: "@end", label: ask.words.result, value: Number(result.year) } })
  const gap = result.year - result.budget, draft = version.stage === "draft", mine = version.worked || version.by === book.actor, dirty = chosen.filter(item => item.next !== item.change).length, can = (step: BudgetStep) => book.can.includes(step)
  const bad = chosen.some(item => item.bad)
  return {
    state: "ready", version: version.id, name: titled(version), stage: version.stage, locked: version.locked, by: book.names[version.by] ?? "", when: localInstant(version.at, ask.locale), currency,
    closed: lines[0]!.months.filter(month => month.closed).length, open: lines[0]!.months.filter(month => !month.closed).length,
    versions: book.versions.map(item => ({ id: item.id, name: titled(item), stage: item.stage, locked: item.locked, chosen: item === version })),
    rows: [...lines.map((line, i) => row(line.line, line.label, line.income ? "income" : "cost", forecasts[i]!)), row("", "", "result", result)],
    sliders: chosen.map((item, i) => {
      const line = lines[i]!, effect = (forecasts[i]!.ahead - aheadOf(line)) * (line.income ? 1n : -1n)
      return { line: item.line, label: line.label, income: line.income, change: item.next, low: item.low, high: item.high, text: item.typed ?? percentText(item.next), shown: percentShown(item.next),
        ahead: cash(forecasts[i]!.ahead), effect: effect === 0n ? "" : cash(size(effect)), helps: effect > 0n ? "good" : effect < 0n ? "bad" : "", dirty: item.next !== item.change, bad: item.bad }
    }),
    dirty, bad, year: cash(result.year), budget: cash(result.budget), gap: cash(size(gap)), gapSide: side(gap), exact: money(result.year, currency),
    closedGap: cash(size(result.soFar - result.passed)), closedSide: side(result.soFar - result.passed), openGap: cash(size(result.year - result.budget - result.soFar + result.passed)), openSide: side(result.year - result.budget - result.soFar + result.passed),
    line: at < 0 ? "" : lines[at]!.line, lineLabel: at < 0 ? "" : lines[at]!.label, against: other ? titled(other) : "", difference: cash(size(difference)), differenceSide: side(difference),
    chart: monthly(shown), steps: waterfall,
    notes: book.notes.filter(note => note.version === version.name).map(note => ({ id: note.id, text: note.text, by: book.names[note.by] ?? "", when: localInstant(note.at, ask.locale) })),
    canSet: can("set") && draft && !version.locked, still: can("set") && !(draft && !version.locked), canLock: can("lock") && draft && !version.locked, canUnlock: can("unlock") && draft && version.locked,
    canSend: can("send") && draft, canApprove: can("approve") && version.stage === "sent" && !mine, canReturn: can("giveBack") && version.stage === "sent",
    canNote: can("note"), needsOther: can("approve") && version.stage === "sent" && mine,
    why: ask.why.open ? explainBudget({ pick: ask.why, lines, forecasts, result, pages: book.pages, chart: monthly, cash, exact: value => money(value, currency), monthName: nameMonth,
      records: book.lines.flatMap(line => line.months.map(month => ({ line: line.line, month: month.month, id: month.id }))),
      assumptions: chosen.map(item => ({ line: item.line, id: item.id, shown: percentShown(item.next) })) }) : unexplained(),
  }
}

export const blankBudget = (): BudgetView => ({
  state: "missing", version: "", name: "", stage: "", locked: false, by: "", when: "", currency: "", closed: 0, open: 0, versions: [], rows: [], sliders: [], dirty: 0, bad: false, year: "", budget: "", gap: "", gapSide: 0, exact: "", closedGap: "", closedSide: 0, openGap: "", openSide: 0,
  line: "", lineLabel: "", against: "", difference: "", differenceSide: 0, chart: chartData({ kind: "line", format: { style: "number" }, series: [], points: [] }),
  steps: chartData({ kind: "waterfall", format: { style: "number" }, digits: 0, tones: ["emerald", "rose"], steps: [], end: { id: "end", label: "", value: 0 } }), notes: [],
  canSet: false, still: false, canLock: false, canUnlock: false, canSend: false, canApprove: false, canReturn: false, canNote: false, needsOther: false, why: unexplained(),
})

export async function loadPlan(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, locale: string): Promise<PlanBase> {
  const open = await openWork(send, adapters, pin, decodeStrict(localeText, locale))
  try {
    if (open.active.schedules.some(item => item.id === page)) return { state: "ready", reason: "", facts: await assignFacts(open, page) }
    return open.active.budgets.some(item => item.id === page) ? { state: "ready", reason: "", facts: JSON.stringify((await bookOf(open, page)).book) } : await basisOf(open, page)
  } catch (error) {
    if (error instanceof Missing) return { state: "missing", reason: error.message, facts: "" }
    throw error
  }
}

const planned = ({ currency, lines, versions, assumptions }: Book) => JSON.stringify([currency, lines, versions, assumptions])
const decimal = (minor: bigint, currency: string) => {
  const digits = currencyDigits(currency), size = 10n ** BigInt(digits)
  return minor / size + (digits ? "." + String(minor % size).padStart(digits, "0") : "")
}

type Task = { action: string; ids: Record<string, string>; input: Record<string, string | number> }

function tasksFor(plan: GeneratedBudget, book: Book, ask: Ask, step: BudgetStep, text: string, noteId: string): Task[] {
  const version = book.versions.find(item => item.id === ask.version)
  if (!version) throw Error("Plan unavailable")
  const ids = { [plan.pins.version]: version.id }
  if (step === "note") return [{ action: plan.actions.note, ids: { ...ids, [plan.pins.note]: noteId }, input: { [plan.notes.text]: text.trim() } }]
  if (step !== "set") return [{ action: plan.actions[step], ids, input: namesRevision(plan.versions, step) ? { previous: version.revision } : {} }]
  return assumed(book, version, ask.changes.filter(item => item.page === plan.id)).filter(item => !item.bad && item.next !== item.change).map(item => ({ action: plan.actions.set, ids: { ...ids, [plan.pins.assumption]: item.id },
    input: { [plan.assumptions.change]: item.next, [plan.assumptions.forecast]: decimal(changed(BigInt(item.base), item.next), book.currency) } }))
}

export async function actBudget(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, facts: string, raw: unknown, step: string, text: string, earlier: string): Promise<BudgetResult> {
  const ask = decodeStrict(AskSchema, raw), known = decodeStrict(Schema.Literals(["set", "lock", "unlock", "send", "approve", "giveBack", "note"]), step)
  const answered = (status: string, more: Partial<BudgetResult> = {}): BudgetResult => earlier && (status === "stale" || status === "failed") ? answered("unknown", { ...more, attempt: earlier }) : ({ status, receipt: "", code: "", message: "", step, saved: 0, attempt: "", ...more })
  const attempt = earlier || crypto.randomUUID()
  let started = false, saved = 0, receipt = ""
  try {
    const open = await openWork(send, adapters, pin, ask.locale), { plan, book, request, active } = await bookOf(open, page)
    if (!plan.can.includes(known)) return answered("denied")
    const seen = readBook(facts), retried = earlier !== "" && namesRevision(plan.versions, known)
    if (known !== "note" && !retried && planned(book) !== planned(seen)) return answered("stale")
    const noteId = known === "note" ? "note-" + (await digest([attempt, text.trim()])).replace(/[^a-f0-9]/g, "").slice(-32) : ""
    const tasks = tasksFor(plan, retried ? seen : book, ask, known, text, noteId)
    const submit: Send = (path, init) => { started = true; return request(path, init) }
    for (const task of tasks) {
      const token = await digest([active.actor, attempt, task])
      const result = await installedAction(submit, task.action, task.ids, task.input, token)
      if (result.kind === "committed") { saved++; receipt = result.receipt; continue }
      if (result.kind === "unknown" || result.kind === "sent") return answered("unknown", { saved, attempt })
      if (/snapshot_moved|\.stale/.test(result.code)) return answered("stale", { saved })
      if (result.code === "action.permission_denied" || result.code.startsWith("authz.")) return answered("denied", { saved })
      const refusal = await refusalText(open, adapters, plan.versions.object, result.code, ask.locale)
      return answered("refused", { saved, code: result.code, message: refusal || result.message || result.explanation })
    }
    return answered("confirmed", { receipt, saved })
  } catch (error) {
    return answered(error instanceof Missing ? "stale" : started ? "unknown" : halted(error), { saved, attempt: started ? attempt : earlier })
  }
}
