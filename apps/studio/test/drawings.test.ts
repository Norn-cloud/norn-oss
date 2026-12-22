import { test } from "bun:test"
import { deepStrictEqual, ok, strictEqual, throws } from "node:assert/strict"
import { boardView } from "../exact/board.ts"
import { calendarView, monthWindow, shiftMonth, type CalendarInput } from "../exact/calendar.ts"
import { chartData, chartTones } from "../exact/chart.ts"
import { dateLine, limitBar, partsBar, trendLine, twoMarks } from "../exact/figure.ts"
import { laneData, type LaneBarInput, type LaneMarkInput } from "../exact/lanes.ts"
import { stripData, timelineData, timelineHeights, type TimelineInput } from "../exact/timeline.ts"
import { Arbitrary, between, checkProperty, constantFrom, Effect, literals } from "../../../tools/norn-ts/test/property.ts"

const law = <A>(name: string, inputs: Arbitrary.Arbitrary<A>, holds: (value: A) => void, runs = 300) =>
  test(name, () => Effect.runPromise(checkProperty(name, inputs, value => Effect.sync(() => holds(value)), { runs })), 60_000)
const flag = literals([true, false])
const list = <A>(item: Arbitrary.Arbitrary<A>, minLength: number, maxLength: number) => Arbitrary.array(item, { minLength, maxLength })
const near = (left: number, right: number, within = 0.002) => ok(Math.abs(left - right) <= within, `${left} is not ${right}`)
const cents = (value: number) => "$" + (value / 100).toFixed(2)
const day = (at: number) => new Date(at * 86_400_000).toISOString().slice(0, 10)
const latin = /[A-Za-z]/

const stages = ["draft", "review", "closed"]
law("a board places every record once, in order, with only the moves that change its stage", Arbitrary.all({
  rows: list(constantFrom(["", ...stages]), 0, 8), moves: list(constantFrom(stages), 0, 3), counted: list(flag, 3, 3), fault: literals(["", "", "", "record", "lane", "move", "row", "count"]),
}), ({ rows, moves, counted, fault }) => {
  const items = rows.map((lane, at) => ({ id: "r" + at, lane })), size = (id: string) => items.filter(row => row.lane === id).length
  const lanes = stages.map(id => ({ id, label: id.toUpperCase(), state: "upcoming" as const, terminal: false }))
  const offers = moves.map((toId, at) => ({ id: "m" + at, label: "", from: "", to: "", fromId: "", toId, available: true, reason: "" }))
  const counts = new Map(stages.flatMap((id, at) => counted[at] ? [[id, size(id) + at] as const] : []))
  const data = { lanes, rows: items, moves: new Map(items.map(row => [row.id, offers])), counts }
  const broken = { "": data, record: { ...data, rows: [...items, { id: "r0", lane: "draft" }, { id: "r0", lane: "draft" }] }, lane: { ...data, lanes: [...lanes, lanes[0]!] }, move: { ...data, rows: [{ id: "x", lane: "draft" }], moves: new Map([["x", [{ ...offers[0]!, toId: "lost" }]]]) },
    row: { ...data, rows: [{ id: "x", lane: "lost" }] }, count: { ...data, rows: [{ id: "x", lane: "draft" }, { id: "y", lane: "draft" }], counts: new Map([["draft", 1]]) } }[fault]
  if (fault) return throws(() => boardView(broken as typeof data), TypeError)
  const view = boardView(data), shown = [...stages, ...(rows.includes("") ? [""] : [])]
  deepStrictEqual(view.lanes.map(lane => lane.id), shown)
  for (const lane of view.lanes) {
    deepStrictEqual(lane.items.map(item => item.row), items.filter(row => row.lane === lane.id))
    for (const item of lane.items) deepStrictEqual(item.moves, offers.filter(move => move.toId !== lane.id))
    strictEqual(lane.count, counts.get(lane.id) ?? -1)
  }
  strictEqual(view.start, shown.find(id => size(id)) ?? "draft")
})

law("a figure states the exact difference, keeps within its bar and shows nothing when a value is missing", Arbitrary.all({
  value: between(0, 9_999_999), limit: between(1, 9_999_999), allowed: constantFrom<number | null>([null, 0, 5, 100, 50_000]), lost: literals(["", "", "", "value", "limit", "both"]), same: flag, wrong: constantFrom([null, Number.NaN, Number.POSITIVE_INFINITY]),
}), ({ value: first, limit, allowed, lost, same, wrong }) => {
  const value = same ? limit : first, a = lost === "value" || lost === "both" ? wrong : value, b = lost === "limit" || lost === "both" ? wrong : limit
  const bar = limitBar({ value: a, limit: b, show: cents }), marks = twoMarks({ expected: b, actual: a, allowed, show: cents })
  if (lost) {
    for (const figure of [bar, marks]) {
      strictEqual(figure.ready, false)
      ok(Object.values(figure).every(part => typeof part !== "string" || !part.includes("$")))
    }
    return
  }
  const gap = Math.abs(value - limit), text = gap ? cents(gap) : ""
  deepStrictEqual([bar.state, bar.value, bar.limit, bar.gap], [value < limit ? "under" : value > limit ? "over" : "at", cents(value), cents(limit), text])
  near(bar.fill / bar.mark, value / limit, 0.02 * Math.max(1, value / limit) * Math.max(1, 1 / bar.mark))
  strictEqual(Math.max(bar.fill, bar.mark), 100)
  deepStrictEqual([marks.state, marks.gap, marks.broken, marks.from], [value > limit ? "more" : value < limit ? "less" : "same", text, allowed !== null && gap > allowed, 50])
  ok(marks.to >= 0 && marks.to <= 100 && marks.room >= 0 && marks.room <= 50.001)
  near(marks.span, Math.abs(marks.to - 50))
  ok(value === limit || marks.to === 50 || marks.to > 50 === value > limit)
  if (allowed) near(marks.room * gap, 2 * marks.span * allowed, 0.002 * (gap + allowed))
})

law("parts add up to their whole, name what is left or over, and a hidden part hides them all", Arbitrary.all({ parts: list(between(0, 9999), 1, 5), total: between(1, 30_000), exact: flag, hidden: between(-3, 5) }), ({ parts, total: given, exact, hidden }) => {
  const sum = parts.reduce((a, b) => a + b, 0), total = exact && sum ? sum : given
  const made = partsBar({ total: hidden === 5 ? null : total, parts: parts.map((value, at) => ({ id: "p" + at, label: "P", value: at === hidden ? null : value })), show: cents })
  if (hidden === 5 || hidden >= 0 && hidden < parts.length) return deepStrictEqual(made, { ready: false, total: "", rest: "", over: "", mark: 0, parts: [] })
  deepStrictEqual([made.total, made.rest, made.over], [cents(total), total > sum ? cents(total - sum) : "", sum > total ? cents(sum - total) : ""])
  deepStrictEqual(made.parts.map(part => part.shown), parts.map(cents))
  near(made.parts.reduce((all, part) => all + part.share, 0), Math.min(100, sum / total * 100), 0.01)
  strictEqual(new Set(made.parts.map(part => part.tone)).size, parts.length)
})

law("a trend keeps every value and its order of height, and needs all of them", Arbitrary.all({ values: list(between(-500, 500), 1, 9), at: between(0, 8), hidden: between(-9, 8) }), ({ values, at, hidden }) => {
  const points = values.map((value, i) => ({ id: "t" + i, label: "L" + i, value: i === hidden ? null : value })), current = at % values.length
  const made = trendLine({ points, current: "t" + current, show: cents })
  throws(() => trendLine({ points, current: "lost", show: cents }))
  strictEqual(made.ready, values.length > 1 && !(hidden >= 0 && hidden < values.length))
  if (!made.ready) return deepStrictEqual([made.stops, made.low, made.high], [[], "", ""])
  deepStrictEqual([made.current, made.low, made.high, ...made.stops.map(stop => stop.shown)], [current, cents(Math.min(...values)), cents(Math.max(...values)), ...values.map(cents)])
  for (const [i, left] of made.stops.entries()) for (const [j, right] of made.stops.entries()) ok(values[i]! <= values[j]! || left.y < right.y)
})

const locale = literals(["en", "ar"])
law("a date line keeps every known date in order and opens on the next one", Arbitrary.all({ dates: list(Arbitrary.all({ at: between(20_400, 20_460), known: literals([true, true, true, false]) }), 0, 7), now: between(20_395, 20_465), locale }), ({ dates, now, locale }) => {
  const made = dateLine({ now: day(now) + "T09:00:00Z", locale, dates: dates.map(({ at, known }, i) => ({ id: "d" + i, label: "7", at: known ? day(at) : null })) })
  const kept = dates.map(({ at, known }, i) => ({ id: "d" + i, at, known })).filter(date => date.known).sort((a, b) => a.at - b.at)
  if (kept.length < 2) return deepStrictEqual([made.ready, made.stops, made.now], [false, [], ""])
  deepStrictEqual(made.stops.map(stop => [stop.id, stop.place]), kept.map(({ id, at }) => [id, at < now ? "past" : at > now ? "ahead" : "today"]))
  const next = kept.findIndex(({ at }) => at >= now)
  strictEqual(made.next, next < 0 ? kept.length - 1 : next)
  near(made.stops.reduce((all, stop) => all + stop.width, 0), 100, 0.02)
  for (const stop of made.stops) ok(stop.place === "past" ? stop.x <= made.nowAt : stop.place === "ahead" ? stop.x >= made.nowAt : stop.x === made.nowAt)
  strictEqual(latin.test(made.now + made.stops.map(stop => stop.shown).join("")), locale === "en")
})

const entry = Arbitrary.all({ start: between(-12, 45), length: between(-2, 16), ended: flag })
law("a month shows whole weeks, and each record on every one of its days or counted as hidden", Arbitrary.all({ month: between(0, 40), weekStart: between(0, 6), entries: list(entry, 0, 9), locale, today: between(-5, 40) }), ({ month: offset, weekStart, entries, locale, today }) => {
  const month = shiftMonth("2025-01", offset), first = Date.parse(month + "-01") / 86_400_000, window = monthWindow(month, weekStart)
  strictEqual(shiftMonth(shiftMonth(month, 1), -1), month)
  const low = Date.parse(window.from) / 86_400_000, high = Date.parse(window.to) / 86_400_000, last = Date.parse(shiftMonth(month, 1) + "-01") / 86_400_000 - 1
  deepStrictEqual([(high - low + 1) % 7, new Date(low * 86_400_000).getUTCDay()], [0, weekStart])
  ok(low <= first && low > first - 7 && high >= last && high < last + 7)
  const rows = entries.map(({ start, length, ended }, i): CalendarInput => ({ row: { id: "e" + i, title: "7", status: "", tone: "neutral" }, start: day(first + start), end: ended ? day(first + start + length) : "", change: null }))
  const input = { rows, month, today: day(first + today), weekStart, locale }, view = calendarView(input)
  const spans = entries.map(({ start, length, ended }, i) => ({ id: "e" + i, from: first + start, to: first + start + (ended ? Math.max(0, length) : 0) }))
  deepStrictEqual(view.items.map(item => item.id).sort(), spans.filter(span => span.to >= low && span.from <= high).map(span => span.id).sort())
  view.weeks.forEach((week, w) => week.days.forEach((cell, d) => {
    const at = low + w * 7 + d, here = spans.filter(span => span.from <= at && span.to >= at), drawn = week.pieces.filter(piece => piece.from <= d && piece.from + piece.span > d)
    deepStrictEqual([cell.at, cell.count, cell.hidden, cell.today, cell.inside], [at * 86_400_000, here.length, here.length - drawn.length, at === first + today, day(at).startsWith(month)])
    ok(drawn.every(piece => here.some(span => span.id === piece.item.id)) && new Set(drawn.map(piece => piece.line)).size === drawn.length)
  }))
  for (const week of view.weeks) for (const piece of week.pieces) {
    const span = spans.find(item => item.id === piece.item.id)!, start = Date.parse(week.id) / 86_400_000
    ok(piece.line < 3)
    deepStrictEqual([piece.first, piece.last], [span.from >= start, span.to <= start + 6])
  }
  strictEqual(latin.test(view.title + view.names.join("") + view.items.map(item => item.when).join("")), locale === "en")
  if (rows[0]) throws(() => calendarView({ ...input, rows: [...rows, rows[0]!] }), /Repeated/)
  throws(() => calendarView({ ...input, rows: [{ ...(rows[0] ?? { row: { id: "x", title: "", status: "", tone: "" }, end: "", change: null }), start: month.slice(0, 4) + "-02-30" }] }), /Unreadable/)
})

const hour = 3_600_000, base = new Date(2026, 11, 1).getTime(), end = base + 240 * hour
const mark = Arbitrary.all({ at: between(-30, 270), lane: literals(["a", "b"]), refused: flag, tone: literals(["sky", "violet"]) })
const bar = Arbitrary.all({ start: between(-60, 260), length: between(0, 90), lane: literals(["a", "b"]), open: literals(["", "", "start", "end"]) })
law("lanes show every record in the period once and say what they cut or do not know", Arbitrary.all({ marks: list(mark, 0, 8), bars: list(bar, 0, 4), now: between(200, 300) }), ({ marks, bars, now: hours }) => {
  const now = base + hours * hour, lane = (id: string) => ({ id, label: id, initials: "", icon: "document" })
  const dots = marks.map((made, i): LaneMarkInput => ({ id: "m" + i, lane: made.lane, at: base + made.at * hour, title: "", detail: "", initials: "", icon: "document", tone: made.tone, refused: made.refused }))
  const lines = bars.map((made, i): LaneBarInput => ({ id: "b" + i, lane: made.lane, label: "", tone: "neutral", start: made.open === "start" ? null : base + Math.min(made.start, made.open === "end" ? hours : 999) * hour, end: made.open === "end" ? null : base + (made.start + made.length) * hour }))
  const input = { lanes: [lane("a"), lane("b")], marks: dots, bars: lines, more: 2, from: base, to: end, now, locale: "en" }, made = laneData(input)
  const inside = dots.filter(({ at }) => at >= base && at <= end), crossing = lines.filter(({ start, end: stop }) => (stop ?? now) >= base && (start ?? base) <= end)
  strictEqual(made.ready, inside.length + crossing.length > 0)
  if (!made.ready) return deepStrictEqual(made, { ready: false, more: 0, now: -1, first: "", last: "", lanes: [] })
  for (const { id, stops } of made.lanes) {
    deepStrictEqual(stops.filter(stop => stop.kind !== "bar").flatMap(stop => stop.ids).sort(), inside.filter(item => item.lane === id).map(item => item.id).sort())
    deepStrictEqual(stops.filter(stop => stop.kind === "bar").map(stop => stop.id).sort(), crossing.filter(item => item.lane === id).map(item => item.id).sort())
    for (const [i, stop] of stops.entries()) {
      ok(stop.x >= 0 && stop.x + stop.width <= 100.002 && (!i || stops[i - 1]!.x <= stop.x))
      if (stop.kind === "bar") {
        const own = lines.find(item => item.id === stop.id)!
        deepStrictEqual([stop.unknown, stop.running, stop.before, stop.after], [own.start === null, own.end === null, own.start === null || own.start < base, own.end === null || own.end > end])
        strictEqual(stop.hours * 60 + stop.minutes, own.start === null ? 0 : ((own.end ?? now) - own.start) / 60_000)
        continue
      }
      const held = dots.filter(item => stop.ids.includes(item.id))
      deepStrictEqual([stop.count, stop.refused, stop.from, stop.to, stop.kind], [held.length, held.filter(item => item.refused).length, Math.min(...held.map(item => item.at)), Math.max(...held.map(item => item.at)), held.length > 1 ? "group" : "mark"])
      ok(stop.to - stop.from < 0.0301 * (end - base))
    }
  }
  strictEqual(new Set(made.lanes.flatMap(item => item.stops.map(stop => stop.key))).size, made.lanes.reduce((all, item) => all + item.stops.length, 0))
  if (dots[0]) throws(() => laneData({ ...input, marks: [...dots, dots[0]!] }), /unique/)
  throws(() => laneData({ ...input, marks: [{ ...(dots[0] ?? { id: "x", at: base, title: "", detail: "", initials: "", icon: "", tone: "sky", refused: false }), lane: "lost" }] }), /Unknown lane/)
  throws(() => laneData({ ...input, bars: [{ id: "x", lane: "a", label: "", tone: "neutral", start: end, end: base }] }), /ordered/)
})

const now = new Date(2026, 11, 22, 18).getTime(), local = (at: number) => { const date = new Date(at); return [date.getFullYear(), date.getMonth(), date.getDate()].join("-") }
const happened = Arbitrary.all({ back: between(0, 3000), fold: literals(["", "till", "till", "door"]), refused: literals([false, false, false, true]), plain: literals([false, false, false, true]), initials: literals(["MA", "SR"]) })
const events = Arbitrary.map(list(happened, 0, 24), made => made.map(({ back, ...more }, i): TimelineInput => ({ id: "e" + i, at: now - back * 60_000, title: "e" + i, detail: "", icon: "document", tone: "sky", ...more })))
law("a timeline shows every event once, newest first, and folds only what belongs together", Arbitrary.all({ events, open: flag, grouped: flag, quiet: flag }), ({ events, open, grouped, quiet }) => {
  const folds: string[][] = [], options = { locale: "en", now, grouped, quiet, foldTitle: (items: readonly TimelineInput[]) => { folds.push(items.map(item => item.id)); return "fold" } }
  const closed = timelineData(events, { ...options, open: [] }), inFolds = folds.splice(0)
  const at = new Map(events.map(event => [event.id, Number(event.at)])), byId = new Map(events.map(event => [event.id, event]))
  const alone = closed.rows.filter(row => row.kind === "event").map(row => row.id)
  deepStrictEqual([...alone, ...inFolds.flat()].sort(), events.map(event => event.id).sort())
  strictEqual(closed.count, closed.rows.filter(row => row.kind === "fold" || row.kind === "event" && !row.plain).length)
  if (!grouped) deepStrictEqual([inFolds.length, closed.rows.every(row => row.kind === "event")], [0, true])
  for (const ids of inFolds) {
    const items = ids.map(id => byId.get(id)!)
    ok(ids.length > 1 && items.every(item => item.fold && item.fold === items[0]!.fold && !item.refused && !item.plain && local(Number(item.at)) === local(Number(items[0]!.at))))
    ok(items.every((item, i) => !i || Number(items[i - 1]!.at) - Number(item.at) <= hour && Number(items[i - 1]!.at) >= Number(item.at)))
  }
  const dayCounts = Map.groupBy(events, event => local(Number(event.at)))
  if (grouped) deepStrictEqual(closed.rows.filter(row => row.kind === "day").map(row => row.count), [...dayCounts].sort(([, a], [, b]) => Number(b[0]!.at) - Number(a[0]!.at)).map(([, items]) => items.length))
  if (!quiet || !grouped) ok(closed.rows.every(row => row.kind !== "quiet"))
  const heads = closed.rows.flatMap(row => row.kind === "event" ? [at.get(row.id)!] : row.kind === "fold" ? [at.get(inFolds.find(ids => row.id === "fold:" + ids.at(-1))![0]!)!] : [])
  ok(heads.every((time, i) => !i || heads[i - 1]! >= time))
  let y = 0
  for (const row of closed.rows) { strictEqual(row.y, y); y += timelineHeights[row.kind] }
  strictEqual(closed.height, y)
  if (!open) return
  const spread = timelineData(events, { ...options, open: closed.rows.filter(row => row.kind === "fold").map(row => row.id) })
  deepStrictEqual(spread.rows.filter(row => row.kind === "event").map(row => row.id).sort(), events.map(event => event.id).sort())
})

law("scrolling a long timeline changes which rows are sent and nothing else", Arbitrary.all({ count: between(200, 900), top: between(-500, 60_000), step: between(1, 20) }), ({ count, top, step }) => {
  const events = Array.from({ length: count }, (_, i): TimelineInput => ({ id: "e" + i, at: now - i * step * 60_000, title: "", detail: "", initials: "", icon: "", tone: "", refused: false, fold: "" }))
  const options = { locale: "en", now, open: [], foldTitle: () => "" }, whole = timelineData(events, options), part = timelineData(events, { ...options, top })
  deepStrictEqual([part.height, part.count], [whole.height, count])
  deepStrictEqual(part.rows, whole.rows.filter(row => row.y >= part.from && row.y < part.to))
  const seen = Math.max(0, Math.min(top, whole.height))
  ok(part.from <= Math.max(0, seen - 2900) && part.to >= Math.min(whole.height, seen + 2900) && part.rows.length < 260)
}, 40)

law("an activity strip counts every event of its period once", Arbitrary.all({ days: between(1, 900), events: list(Arbitrary.all({ at: between(-50, 1100), refused: flag }), 0, 20), locale }), ({ days, events, locale }) => {
  const from = base, to = new Date(2026, 11, 1 + days).getTime(), made = stripData({ locale, from, to, events: events.map(({ at, refused }) => ({ at: from + (to - from) / 1000 * at, refused })) })
  const inside = made.bars.length ? events.map(({ at, refused }) => ({ at: from + (to - from) / 1000 * at, refused })).filter(({ at }) => at >= made.bars[0]!.from && at < made.bars.at(-1)!.to) : []
  if (!made.ready) return ok(events.every(({ at }) => at < 0 || at >= 1000))
  ok(made.bars[0]!.from <= from && made.bars.at(-1)!.to >= to && made.bars.length <= 63)
  for (const [i, bar] of made.bars.entries()) {
    const held = inside.filter(({ at }) => at >= bar.from && at < bar.to)
    deepStrictEqual([bar.count, bar.refused, i ? made.bars[i - 1]!.to : bar.from], [held.length, held.filter(item => item.refused).length, bar.from])
  }
  strictEqual(latin.test(made.first + made.last), locale === "en")
})

const status = new Set(["emerald", "amber", "rose"])
law("a chart series without a chosen tone never borrows a status colour, and no two look the same", Arbitrary.all({ count: between(1, 8), kind: literals(["line", "bar"]) }), ({ count, kind }) => {
  const { series } = chartData({ kind, format: { style: "number" }, points: [], series: Array.from({ length: count }, (_, i) => ({ id: "s" + i, label: "S" + i })) })
  ok(series.every(item => !status.has(item.tone) && (chartTones as readonly string[]).includes(item.tone)))
  strictEqual(new Set(series.map(item => item.tone + item.hollow)).size, count)
})
