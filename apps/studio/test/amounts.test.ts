import { test } from "bun:test"
import { deepStrictEqual, ok, throws } from "node:assert/strict"
import { changed, forecastLine, resultOf, shared, stepsBetween, type BudgetLine } from "../exact/budget-plan.ts"
import { chartData } from "../exact/chart.ts"
import { fitsLimits, pickPlan, planChoices, planFixes, planKey, planLimit, provePlan, scorePlan, type PlanProblem } from "../exact/decide-plan.ts"
import { explainBudget, explainPlan } from "../exact/explain.ts"
import { gridData, type GridSource } from "../exact/grid.ts"
import { purchaseSnapshot } from "../exact/installed.ts"
import { receivables } from "../exact/receivables.ts"
import { parseReport } from "../exact/review-input.ts"
import { brokenLimit, limitsOf } from "../exact/rule-limits.ts"
import { mixedCurrencies } from "../exact/view-sources.ts"
import { viewSurfaces } from "../exact/view-surfaces.ts"
import { formatMoney } from "../exact/record-model.ts"
import { formInput, majorUnits } from "../exact/work-form.ts"
import { currencyDigits, minorUnits, money, type CellRow, type WorkContext } from "../exact/work-items.ts"
import { Arbitrary, between, checkProperty, constantFrom, Effect, literals } from "../../../tools/norn-ts/test/property.ts"

const law = <A>(name: string, inputs: Arbitrary.Arbitrary<A>, holds: (value: A) => void | Promise<void>, runs = 200) =>
  test(name, () => Effect.runPromise(checkProperty(name, inputs, value => Effect.promise(async () => holds(value)), { runs })), 60_000)

const flag = literals([true, false])
const currency = literals(["USD", "EGP", "JPY", "KWD", "CLF"])
const minor = Arbitrary.map(Arbitrary.all({ high: between(0, 9_000_000), low: between(0, 999_999), small: flag, less: flag }), ({ high, low, small, less }) => (small ? low : high * 1_000_000 + low) * (less ? -1 : 1))
const sum = (values: readonly bigint[]) => values.reduce((all, value) => all + value, 0n)
const read = (shown: string) => BigInt(shown.replace("\u2212", "-").replace(/[^\d-]/g, ""))
const spell = (digits: string, arabic: boolean) => arabic ? digits.replace(/\d/g, digit => String.fromCharCode(0x660 + Number(digit))).replace(".", "\u066b") : digits

law("an amount keeps every minor unit from typing to saving to showing", Arbitrary.all({ minor, currency, arabic: flag, grouped: flag }), made => {
  const typed = majorUnits(made.minor, made.currency), [whole = "", part] = typed.split(".")
  const raw = spell((made.grouped ? whole.replace(/\B(?=(\d{3})+(?!\d))/g, ",") : whole) + (part ? "." + part : ""), made.arabic)
  deepStrictEqual(formInput([{ key: "amount", type: { kind: "int" }, currency: made.currency }], { amount: raw }), { amount: made.minor === 0 ? 0 : made.minor })
  deepStrictEqual(minorUnits(typed, made.currency), BigInt(made.minor))
  deepStrictEqual(read(money(made.minor, made.currency)), BigInt(made.minor))
})

law("an amount with parts of a minor unit or outside its limits is refused, never rounded",
  Arbitrary.all({ units: between(0, 5000), extra: between(1, 9), currency, low: between(0, 2500), width: between(0, 2500), finer: flag }), made => {
    const type = { kind: "int" as const, lo: made.low, hi: made.low + made.width }
    const text = majorUnits(made.units, made.currency), raw = made.finer ? text + (currencyDigits(made.currency) ? "" : ".") + made.extra : text
    const save = () => formInput([{ key: "amount", type, currency: made.currency }], { amount: raw })
    if (made.finer || made.units < type.lo || made.units > type.hi) throws(save)
    else deepStrictEqual(save(), { amount: made.units })
  })

const months = between(1, 6)
const lines = Arbitrary.flatMap(Arbitrary.all({ months, closed: between(0, 6) }), size => Arbitrary.map(Arbitrary.array(Arbitrary.all({ income: flag, change: between(-10_000, 10_000), other: between(-10_000, 10_000),
  cells: Arbitrary.array(Arbitrary.all({ budget: between(0, 5_000_000), actual: between(0, 5_000_000) }), { minLength: size.months, maxLength: size.months }) }), { minLength: 1, maxLength: 5 }), made =>
  made.map(({ cells, ...rest }, at) => ({ ...rest, line: { line: "l" + at, label: "L" + at, position: at, income: rest.income, months: cells.map((cell, i) =>
    ({ month: "2027-0" + (i + 1) + "-01", budget: BigInt(cell.budget), closed: i < size.closed, actual: i < size.closed ? BigInt(cell.actual) : 0n })) } satisfies BudgetLine }))))

law("a planned change is the exact share rounded to the nearest unit, and a change past the limits is refused", Arbitrary.all({ base: minor, change: between(-12_000, 12_000) }), ({ base, change }) => {
  if (base < 0 || Math.abs(change) > 10_000) { throws(() => changed(BigInt(base), change)); return }
  const off = (changed(BigInt(base), change) * 10_000n - BigInt(base) * BigInt(10_000 + change)) * 2n
  ok(off <= 10_000n && off > -10_000n)
})

law("sharing a total loses and invents nothing", Arbitrary.all({ total: between(0, 9_000_000), weights: Arbitrary.array(between(0, 10_000), { minLength: 1, maxLength: 12 }) }), ({ total, weights }) => {
  const parts = () => shared(BigInt(total), weights.map(BigInt))
  if (total && weights.every(weight => !weight)) { throws(parts); return }
  deepStrictEqual(sum(parts()), BigInt(total))
  ok(parts().every((part, at) => part >= 0n && (weights[at] || !part)))
})

law("a plan adds up across its months, its lines and its steps", lines, made => {
  const all = made.map(item => item.line), one = made.map(item => forecastLine(item.line, item.change)), two = made.map(item => forecastLine(item.line, item.other))
  for (const item of one) {
    deepStrictEqual(sum(item.months.map(month => month.actual ?? month.forecast!)), item.year)
    deepStrictEqual(item.soFar + item.ahead, item.year)
  }
  const result = resultOf(all, one), signed = (values: readonly bigint[]) => sum(values.map((value, at) => all[at]!.income ? value : -value))
  deepStrictEqual(result.year, signed(one.map(item => item.year)))
  deepStrictEqual(result.budget, signed(one.map(item => item.budget)))
  deepStrictEqual(result.year, sum(result.months.map(month => month.actual ?? month.forecast!)))
  deepStrictEqual(sum(stepsBetween(all, one.map(item => item.year), two.map(item => item.year)).map(step => step.value)), resultOf(all, two).year - result.year)
})

const quiet = chartData({ kind: "line", format: { style: "number" }, series: [], points: [] })
law("the reasons given for a budget figure add up to its difference and point the right way", Arbitrary.all({ made: lines, line: between(-1, 4), month: between(-1, 5) }), ({ made, line, month }) => {
  const all = made.map(item => item.line), forecasts = made.map(item => forecastLine(item.line, item.change)), result = resultOf(all, forecasts)
  const pick = { line: all[line]?.line ?? "", month: result.months[month]?.month ?? "" }
  const found = explainBudget({ pick, lines: all, forecasts, result, pages: { lines: "", assumptions: "" }, records: [], assumptions: [], chart: () => quiet, cash: String, exact: String, monthName: name => name })
  const item = pick.line ? forecasts[line]! : result, cell = item.months[month], gap = cell ? (cell.actual ?? cell.forecast!) - cell.budget : item.year - item.budget
  deepStrictEqual(BigInt(found.side) * BigInt(found.gap), gap)
  if (!(pick.line && cell)) deepStrictEqual(sum(found.parts.map(part => read(part.value))), gap)
  const good = pick.line && !all[line]!.income ? -gap : gap
  deepStrictEqual(found.tone, good > 0n ? "good" : good < 0n ? "bad" : "")
})

const problem: Arbitrary.Arbitrary<PlanProblem> = Arbitrary.flatMap(between(1, 3), days => {
  const units = (high: number) => Arbitrary.array(between(0, high), { minLength: days, maxLength: days })
  return Arbitrary.all({ paths: Arbitrary.array(units(30), { minLength: 1, maxLength: 4 }), current: units(4), most: units(5), locked: Arbitrary.array(flag, { minLength: days, maxLength: days }),
    perUnit: between(1, 9), unitCost: between(1, 100), changeCost: between(0, 150), maxChange: between(0, 4) })
})
const every = (p: PlanProblem) => p.current.map((now, day) => {
  const low = p.locked[day] ? now : Math.max(0, now - p.maxChange), high = p.locked[day] ? now : Math.min(Math.max(p.most[day]!, now), now + p.maxChange)
  return Array.from({ length: high - low + 1 }, (_, i) => low + i)
}).reduce<number[][]>((plans, units) => plans.flatMap(plan => units.map(unit => [...plan, unit])), [[]]).map(units => scorePlan(p, units))

law("the cheapest plan offered is the cheapest there is, and its proof never flatters it", Arbitrary.all({ problem, maxCost: between(0, 1500), minCovered: between(1, 4) }), ({ problem: p, ...limits }) => {
  const all = every(p), found = planChoices(p), keys = new Set(all.map(plan => planKey(plan.units))), fits = all.filter(plan => fitsLimits(plan, limits)), mine = found.filter(plan => fitsLimits(plan, limits))
  ok(found.length <= planLimit && found.every(plan => keys.has(planKey(plan.units))) && planKey(found[0]!.units) === planKey(p.current))
  deepStrictEqual(mine.length === 0, fits.length === 0)
  deepStrictEqual(provePlan(p, "cost", limits, all[0]!) === undefined, fits.length === 0)
  if (!mine.length) {
    for (const fix of planFixes(p, limits, 5)) {
      const eased = planChoices({ ...p, ...fix.kind === "change" ? { maxChange: fix.value } : fix.kind === "unlock" ? { locked: p.locked.map(() => false) } : {} })
      ok(eased.some(plan => fitsLimits(plan, { maxCost: fix.kind === "budget" ? fix.value : limits.maxCost, minCovered: fix.kind === "weeks" ? fix.value : limits.minCovered })))
    }
    return
  }
  deepStrictEqual(pickPlan(mine, "cost")!.cost, pickPlan(fits, "cost")!.cost)
  for (const plan of mine) deepStrictEqual(provePlan(p, "cost", limits, plan)!.gap, plan.cost - pickPlan(fits, "cost")!.cost)
  ok(provePlan(p, "changes", limits, pickPlan(mine, "changes")!)!.gap >= pickPlan(mine, "changes")!.changes - pickPlan(fits, "changes")!.changes)
  deepStrictEqual(provePlan(p, "served", limits, pickPlan(mine, "served")!)!.gap, pickPlan(fits, "served")!.covered - pickPlan(mine, "served")!.covered)
}, 150)

law("the reasons given for a staff cost add up to it", Arbitrary.all({ problem, pick: between(0, 80) }), ({ problem: p, pick }) => {
  const plans = planChoices(p), plan = plans[pick % plans.length]!, current = scorePlan(p, p.current)
  const found = explainPlan({ pick: "cost", problem: p, plan, current, through: 20_000, days: p.current.map((_, i) => ({ id: "d" + i, day: "D" + i, low: 0, mid: 0, high: 0 })), byStep: [], held: [], goal: "cost", proof: undefined,
    pages: { days: "", rates: "", visits: "" }, rate: "", cash: String, dateName: String, shortDate: String, average: String })
  deepStrictEqual([sum(found.parts.map(part => read(part.value))), found.value], [BigInt(plan.cost), String(plan.cost)])
})

law("a step chart is drawn only when its steps reach the end", Arbitrary.all({ start: between(-90_000, 90_000), steps: Arbitrary.array(between(-90_000, 90_000), { minLength: 1, maxLength: 8 }), off: between(-1, 1) }), ({ start, steps, off }) => {
  const draw = () => chartData({ kind: "waterfall", format: { style: "currency", currency: "USD" }, digits: 2, tones: ["emerald", "rose"], start: { id: "a", label: "A", value: start },
    steps: steps.map((value, i) => ({ id: "s" + i, label: "S", value })), end: { id: "z", label: "Z", value: steps.reduce((all, value) => all + value, start) + off } })
  if (off) throws(draw)
  else deepStrictEqual(draw().points.slice(1, -1).map(point => Math.round(point.values.find(value => value.present)!.value * 100)), steps)
})

const cents = (value: number) => (value < 0 ? "-" : "") + (Math.abs(value) - Math.abs(value) % 100) / 100 + "." + String(Math.abs(value) % 100).padStart(2, "0")
law("a table total is the exact sum of its rows and unknown when one is missing", Arbitrary.array(Arbitrary.all({ value: between(-9_000_000, 9_000_000), known: literals([true, true, true, false]), parent: between(-1, 5) }), { minLength: 1, maxLength: 12 }), rows => {
  const parents = rows.map((row, at) => row.parent < at ? row.parent : -1), leaf = rows.map((_, at) => !parents.includes(at))
  const source: GridSource = { columns: [{ id: "name", label: "Name", kind: "text" }, { id: "cost", label: "Cost", kind: "currency", currency: "USD", total: "sum" }],
    rows: rows.map((row, at) => ({ key: "r" + at, ...parents[at]! < 0 ? {} : { parent: "r" + parents[at] }, values: { name: "Row", cost: leaf[at] && row.known ? cents(row.value) : null } })) }
  const total = gridData(source, { limit: 50, total: "Total" }).foot[0]!.cells[1]!.text
  const open = rows.filter((_, at) => leaf[at])
  if (open.some(row => !row.known)) ok(!/\d/.test(total))
  else deepStrictEqual(read(total), sum(open.map(row => BigInt(row.value))))
})

const hash = (value: number) => "sha256:" + String(value).padStart(64, "0")
law("a report is accepted only when its rows, its printed total and its difference agree",
  Arbitrary.all({ rows: between(0, 900_000), printed: between(0, 900_000), off: literals([0, 0, 1, -1]), whole: literals([true, true, false]), pages: between(1, 4), missing: literals([false, false, true]) }), made => {
    const delta = made.rows - made.printed
    const text = JSON.stringify({ caseId: "c1", caseRef: "r1", currency: "USD", sourceLocation: { page: 1, line: 1 },
      source: { receiptRef: "a", receiptDigest: hash(1), receiptSchema: "s", evidenceKey: "e", reportDigest: hash(2), reportSchema: "s", redactedSourceKey: "k" },
      diagnostic: { status: delta ? "ambiguous" : "balanced", pages: made.pages, rows: 3, distinctRows: made.missing ? 2 : 3, repeatedRows: 0, repeatedPairs: [], repeatedPairsTruncated: false,
        pageEvidence: Array.from({ length: made.pages }, (_, i) => ({ page: i + 1, schema: "s", documentDigest: hash(i + 3) })), traversalStartedAtOne: true, reachedEnd: true, windowComplete: made.whole,
        exactObservedRowSum: cents(made.rows), singlePrintedTotal: cents(made.printed), delta: cents(delta + made.off), ambiguity: delta ? "amount_mismatch" : "none" } })
    if (made.off || !made.whole || made.missing) { throws(() => parseReport(text)); return }
    const { input } = parseReport(text)
    deepStrictEqual([input.line_total_minor, input.printed_total_minor], [made.rows, made.printed])
  })

const outcomes: Record<string, (left: number, right: number) => boolean> = { gt: (a, b) => a > b, ge: (a, b) => a >= b, lt: (a, b) => a < b, le: (a, b) => a <= b }
law("the limit shown beside a form is the limit the rule enforces, to the unit",
  Arbitrary.all({ fun: constantFrom(Object.keys(outcomes)), flip: flag, not: flag, cost: between(1, 40), bound: between(0, 4000), units: between(0, 200) }), made => {
    const ops = [{ kind: "param", param: 0 }, { kind: "param", param: 1 }, { kind: "bin", fun: "mul", lhs: 0, rhs: 1 }, { kind: "const", value: { kind: "int", value: made.bound } },
      { kind: "bin", fun: made.fun, lhs: made.flip ? 3 : 2, rhs: made.flip ? 2 : 3 }, ...made.not ? [{ kind: "un", fun: "not", arg: 4 }] : []]
    const [limit, ...more] = limitsOf("a.limit", { program: { params: [{ name: "cost" }, { name: "units" }], body: { result: ops.length - 1, lets: ops.map((op, id) => ({ id, op })) } } }, new Map())
    deepStrictEqual(more, [])
    const refuses = (units: number) => (made.flip ? outcomes[made.fun]!(made.bound, made.cost * units) : outcomes[made.fun]!(made.cost * units, made.bound)) !== made.not
    const broken = brokenLimit(limit!, { cost: made.cost, units: made.units }, () => undefined, ["units"], () => ({ lo: 0n, hi: 1_000_000n }))
    deepStrictEqual(!!broken, refuses(made.units))
    if (broken?.pass?.input !== "units") return
    const edge = Number(broken.pass.value)
    deepStrictEqual([refuses(edge), refuses(edge + (broken.pass.most ? 1 : -1))], [false, true])
  })

const orders = Arbitrary.array(Arbitrary.all({ amount: between(1, 5_000_000), paid: between(0, 100), currency: literals(["USD", "EGP"]) }), { minLength: 1, maxLength: 12 })
law("the queue totals are the sum of every order, kept apart by currency", orders, async made => {
  const rows = made.map((order, i): CellRow => ({ id: "ORD-" + i, version: 1, state: "open", values: { order_ref: "ORD-" + i, currency: order.currency, customer: "C", account_ref: "A", amount_minor: order.amount, reported_minor: 0,
    report_reference: "", received_minor: Math.floor(order.amount * order.paid / 100), status: "open" } }))
  const context: WorkContext = { actor: "user:sam", roles: ["collector"], practice: false, locale: "en", names: new Map(), people: async () => ({}), read: async type => type === "receivables.Receivable" ? rows : [] }
  const { metrics } = await receivables.load(context)
  const totals = (pick: (values: Record<string, unknown>) => number) => [...new Set(made.map(order => order.currency))].sort().map(code => money(sum(rows.filter(row => row.values.currency === code).map(row => BigInt(pick(row.values)))), code)).join(" · ")
  deepStrictEqual(metrics.map(metric => metric.value), [totals(row => Number(row.amount_minor)), totals(row => Number(row.received_minor)), totals(row => Number(row.amount_minor) - Number(row.received_minor))])
})

law("purchasing totals are shown only when the list and both summaries agree", Arbitrary.all({ made: orders, wrong: literals(["", "", "total", "received", "unpaid", "orders", "version", "hidden", "more", "scope"]) }), ({ made, wrong }) => {
  const objectType = "purchasing.Order", scope = "one/main", off = (name: string) => wrong === name ? 1 : 0
  const values = made.map(order => ({ customer: "C", amount: order.amount, received: Math.floor(order.amount * order.paid / 100), flagged: false, reported: 0, reference: "", placed: "2026-12-06", currency: "USD" }))
  const records = values.map((value, i) => ({ objectType, id: "ORD-" + i, scope: wrong === "scope" ? "two/main" : scope, version: 1, withheld: false, withheldProperties: wrong === "hidden" ? ["amount"] : [], values: value }))
  const total = values.reduce((all, value) => all + value.amount, 0), received = values.reduce((all, value) => all + value.received, 0), unpaid = values.filter(value => value.received < value.amount).length
  const show = () => purchaseSnapshot({ objectType, records, quarantineCount: 0, next: wrong === "more" ? "x" : null, total: { count: records.length, approximate: false } },
    { viewId: "purchasing.balances", snapshotVersion: 1, rows: [{ orders: records.length + off("orders"), total: total + off("total"), received: received + off("received") }] },
    { viewId: "purchasing.outstanding", snapshotVersion: 1 + off("version"), rows: [{ unpaid: unpaid + off("unpaid") }] }, scope)
  if (wrong) { throws(show); return }
  const shown = show()
  deepStrictEqual([shown.total, shown.received, shown.unpaid], [total, received, unpaid])
})

const plain = (minor: bigint) => (minor < 0n ? "-" : "") + majorUnits(Number(minor < 0n ? -minor : minor), "USD")
const viewRows = Arbitrary.array(Arbitrary.all({ minor: between(-9_999_999, 9_999_999), code: literals(["USD", "EGP"]), missing: literals([false, false, false, true]) }), { minLength: 2, maxLength: 10 })
law("a report never adds or compares money in different currencies", Arbitrary.all({ rows: viewRows, unsplit: between(0, 30) }), ({ rows, unsplit }) => {
  const made = rows.map((row, i) => ({ ...row, code: i === unsplit ? "" : row.code, value: plain(BigInt(row.minor)) }))
  const field = (id: string, type: string, value: string, kind: string) => ({ id, label: id, type, value, display: value, missing: false, technical: false, source: { kind, field: id } })
  const table = made.map((row, i) => ({ key: "r" + i, fields: [field("shop", "text", "Shop " + i, "field"), { ...field("total", "decimal", row.value, "sum"), missing: row.missing, currency: row.code }] }))
  const page = (widget: object) => ({ page: "Sales", widget: { view: "shop.sales", ...widget } }) as Parameters<typeof viewSurfaces>[1][number]
  const [metrics, chart] = viewSurfaces(table, [page({ kind: "metrics", columns: ["total"] }), page({ kind: "chart", label: "shop", value: "total", chartKind: "bar" })], false)
  const present = made.flatMap((row, i) => row.missing ? [] : [{ ...row, key: "r" + i }]), codes = [...new Set(present.map(row => row.code))].sort()
  const of = (code: string) => present.filter(row => row.code === code)
  deepStrictEqual(metrics!.metrics.map(metric => [metric.id, metric.value]), codes.includes("") ? [["total", mixedCurrencies]] : !codes.length ? [["total", "—"]]
    : codes.map(code => [codes.length > 1 ? "total-" + code : "total", formatMoney(plain(sum(of(code).map(row => BigInt(row.minor)))), code)]))
  deepStrictEqual(chart!.points.map(point => [point.id, point.share]), present.filter(row => row.code).map(row => {
    const peak = Math.max(...of(row.code).map(item => Math.abs(item.minor)))
    return [row.key, peak ? Math.round(Math.abs(row.minor) / peak * 100) : 0]
  }))
})
