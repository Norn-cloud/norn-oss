import { expect, test } from "bun:test"
import { activityView, keepFeed, keptView, changeLines, currencyAt, leadingLine, foldTitle, outcomeLine, loadActivity, loadActivityChange, pastAction, readActivity, readKey, readRefused, recordedType, type ActivityEntry, type ActivityFeed, type ActivityLook, type ActivityQuery, type ActivityRow } from "../exact/activity.ts"
import { stagesOf, type StepLine } from "../exact/activity-lanes.ts"
import type { GeneratedObject } from "../exact/generated-model.ts"
import { workNavigation } from "../exact/workspace-navigation.ts"
import { workSession, type Send } from "../exact/work-session.ts"
import { cashCount } from "../exact/cash-count.ts"
import { listsActivity, listsRefusals } from "../scripts/work-reveals.ts"

const day = 86400000
const all = { type: "", id: "", person: "", action: "" }
const change = (version: number, fields: unknown[], more = {}) => ({ commit: version + 10, at: 5 * day + version, definitionsVersion: 1,
  kind: version === 1 ? "created" : "changed", attribution: "recorded", actions: [{ actionId: "shop.approve", actor: "user:kim" }], fields, ...more })
const row = (value: unknown, more = {}) => ({ objectType: "shop.Order", id: "O-1", day: "1970-01-06", partial: false, changedProperties: ["amount"], change: value, ...more })
const hidden = { objectType: "shop.Order", id: "O-1", day: "1970-01-03", partial: true, changedProperties: ["amount"] }
const page = (entries: unknown[], nextCursor?: string) => JSON.stringify({ entries, ...nextCursor ? { nextCursor } : {} })
const field = (key: string, type: object, more = {}) => ({ key, label: key[0]!.toUpperCase() + key.slice(1), type, values: {}, money: null, person: false, ...more })
const order = { type: "shop.Order", label: "Order", fields: [field("amount", { kind: "int" }, { money: { currency: "currency", via: null } }),
  field("currency", { kind: "text" }), field("state", { kind: "enum" }, { values: { open: "Open", paid: "Paid" } }), field("owner", { kind: "text" })] } as unknown as GeneratedObject

const opened = { ...order, fields: order.fields.map(item => ({ ...item, revealable: true })) }
const lines = (value: unknown, currency = "USD") => changeLines(readActivity(page([row(value)]), all).entries[0]!, order, () => currency,
  new Map([["user:sam", "Sam"]]), "en")

test("values keep their exact digits, labels and names", () => {
  const source = page([row(change(2, []))]).replace('"fields":[]', '"fields":[{"property":"amount","masked":false,"before":900719925474099312,"after":120000}]')
  const [entry] = readActivity(source, all).entries
  expect(entry!.change!.fields[0]).toEqual({ property: "amount", masked: false, before: "900719925474099312", after: "120000" })
  expect(lines(change(2, [{ property: "amount", masked: false, before: 100, after: 120000 }, { property: "state", masked: false, before: "open", after: "paid" },
    { property: "owner", masked: false, before: "user:sam" }]))).toEqual([
    { id: "amount", label: "Amount", before: "$1.00", after: "$1,200.00", state: "changed" },
    { id: "state", label: "State", before: "Open", after: "Paid", state: "changed" },
    { id: "owner", label: "Owner", before: "Sam", after: "", state: "changed" },
  ])
  expect(lines(change(1, [{ property: "state", masked: false, after: "open" }]))[0]).toMatchObject({ before: "", after: "Open", state: "set" })
  expect(lines(change(1, [{ property: "owner", masked: false, after: "" }, { property: "state", masked: false, after: null }]))).toEqual([])
  expect(lines(change(2, [{ property: "owner", masked: false, before: "user:sam", after: "" }]))[0]).toMatchObject({ before: "Sam", after: "", state: "changed" })
})

test("a protected value or an amount with no known currency is never shown as a number", () => {
  expect(changeLines(readActivity(page([row(change(2, [{ property: "amount", masked: true }]))]), all).entries[0]!, opened, () => "USD", new Map(), "en")[0]).toMatchObject({ before: "", after: "", state: "protected" })
  expect(lines(change(2, [{ property: "amount", masked: true }]))).toEqual([])
  expect(lines(change(2, [{ property: "amount", masked: false, before: 1, after: 2 }]), "")[0]).toMatchObject({ before: "", after: "", state: "opaque" })
  expect(() => lines(change(2, [{ property: "amount", masked: true, after: 2 }]))).toThrow("Invalid change")
  expect(() => lines(change(2, [{ property: "amount", before: 1, after: 2 }]))).toThrow("Invalid change")
})

test("an amount uses the currency held at that version", () => {
  const read = (values: unknown[]) => readActivity(page(values.map(value => row(value))), all).entries
  const entries: ActivityEntry[] = read([change(3, [{ property: "currency", masked: false, before: "EUR", after: "USD" }]),
    change(2, [{ property: "amount", masked: false, before: 1, after: 2 }])])
  expect(currencyAt(entries, entries[1]!, "currency", "USD")).toBe("EUR")
  expect(currencyAt(entries, entries[0]!, "currency", "USD")).toBe("")
  expect(currencyAt([entries[1]!], entries[1]!, "currency", "USD")).toBe("USD")
  expect(currencyAt([], entries[1]!, "currency", undefined)).toBe("")
})

test("a page that breaks its own rules is refused", () => {
  const valid = row(change(2, []))
  expect(readActivity(page([valid, hidden], "next"), all)).toMatchObject({ next: "next", entries: [{ partial: false }, { partial: true, change: null }] })
  for (const entries of [[{ ...valid, day: "1970-01-07" }], [{ ...hidden, partial: false }], [hidden, valid], [row(change(2, [], { actions: [{ actionId: "shop.approve" }] }))],
    [row(change(2, [], { attribution: "none" }))], [row(change(2, [], { actions: [] }))], [{ ...valid, objectType: "bad" }]]) expect(() => readActivity(page(entries), all)).toThrow()
  expect(() => readActivity(page([valid]), { ...all, person: "user:sam" })).toThrow()
  expect(() => readActivity(page([hidden]), { ...all, action: "shop.approve" })).toThrow()
  expect(() => readActivity(page([valid]), { ...all, type: "shop.Item" })).toThrow()
})

const installed = { id: "cash-count", title: "Cash count", source: "treasury.CashAccount", definition: "a".repeat(64), size: 12, accent: "indigo",
  bindings: [{ action: "treasury.reconcile_count", scope: "record", after: "record", roles: ["supervisor"], ids: ["account", "count", "review", "variance"], inputs: [] }] }
const me = { user: { id: "kim" }, principal: "user:kim", organization: { id: "company" }, roles: ["supervisor"], environmentId: "sample", practice: false,
  revision: "1", sessionPin: "current", operations: true, operationPages: [installed], activity: "all" }
const query: ActivityQuery = { ...all, result: "", period: "", pages: 1, locale: "en" }

function cell(answers: Response[], profile: Record<string, unknown> = me, attempts: Response[] = [], duties = new Response(null, { status: 404 })) {
  const asked: URLSearchParams[] = [], tried: URLSearchParams[] = []
  const send: Send = async path => {
    if (path === "/api/me") return Response.json(profile)
    if (path.startsWith("/api/work/people")) return Response.json({ format: "norn-member-names/1", revision: "1", names: { "user:kim": "Kim", "user:sam": "Sam" } })
    const url = new URL(path, "http://localhost")
    if (url.pathname === "/api/work/duties") return duties
    if (url.pathname === "/api/host/v1/activity/refused") { tried.push(url.searchParams); return attempts.shift() ?? new Response(null, { status: 403 }) }
    if (url.pathname !== "/api/host/v1/activity") return new Response(null, { status: 404 })
    asked.push(url.searchParams)
    return answers.shift() ?? new Response(null, { status: 500 })
  }
  const pin = workSession(profile, [cashCount]).pin
  return { asked, tried, open: (key: string) => loadActivityChange(send, [cashCount], pin, key, "en"), load: (more: Partial<ActivityQuery> = {}) => loadActivity(send, [cashCount], pin, { ...query, ...more }) }
}

test("pages follow the cursor and hidden details leave out who and when", async () => {
  const { asked, load } = cell([new Response(page([row(change(2, []))], "c1")), new Response(page([hidden]))])
  const feed = await load({ pages: 2 })
  expect(asked.map(item => item.get("cursor"))).toEqual([null, "c1"])
  expect(feed).toMatchObject({ state: "ready", more: false, people: [{ id: "user:kim", label: "Kim" }] })
  expect(feed.days.map(item => item.rows[0])).toMatchObject([{ title: "Kim approved O-1", initials: "K", by: "Kim", partial: false },
    { title: "Changed · Order O-1", by: "", time: "", at: -1, date: "1970-01-03", partial: true }])
  expect(feed.days[0]!.rows[0]!.time).toMatch(/^\d\d:\d\d$/)
})

test("one step is one row that names everyone who took part", async () => {
  const both = { actions: [{ actionId: "shop.approve", actor: "user:kim" }, { actionId: "shop.close", actor: "user:sam" }] }
  const { load } = cell([new Response(page([row(change(3, [], { commit: 40, ...both })), row(change(1, [{ property: "amount", masked: false, after: 1 }], { commit: 40, ...both, at: 5 * day + 3 }), { objectType: "shop.Item", id: "I-1" }),
    row(change(2, []))]))])
  const [first, ...rest] = (await load()).days.flatMap(item => item.rows)
  expect(first).toMatchObject({ by: "Kim and Sam", count: 2, initials: "", title: "Kim and Sam · 2 actions · O-1" })
  expect(rest).toHaveLength(1)
})

const attempt = { kind: "refused", actor: "user:sam", actionId: "shop.close", objectType: "shop.Order", id: "O-1", reason: "not_allowed", partial: false, first: 5 * day + 1, last: 5 * day + 9, count: 2 }
const auditor = { ...me, refusals: true }

test("refused attempts appear in order for an auditor only", async () => {
  const body = () => new Response(JSON.stringify({ current: [], entries: [attempt, { kind: "keep", first: 1, last: 1, count: 0 }] }))
  const shown = cell([new Response(page([row(change(2, []))]))], auditor, [body()])
  const feed = await shown.load()
  expect(feed.refusals).toBe(true)
  expect(feed.days[0]!.rows.map(item => [item.kind, item.title, item.count])).toEqual([["refused", "Sam tried to close O-1", 2], ["changed", "Kim approved O-1", 1]])
  const opened = await cell([], auditor, [body()]).open(feed.days[0]!.rows[0]!.id)
  expect(opened).toMatchObject({ state: "ready", exact: "1970-01-06 00:00:00 UTC", calls: [{ by: "Sam", action: "Close" }], records: [{ record: "O-1", lines: [] }] })
  const other = cell([new Response(page([]))], auditor)
  expect(await other.load()).toMatchObject({ state: "ready", refusals: false, days: [] })
  const plain = cell([new Response(page([]))])
  expect((await plain.load()).refusals).toBe(false)
  expect(plain.tried).toEqual([])
  expect(() => readRefused(JSON.stringify({ entries: [{ ...attempt, count: 0 }] }))).toThrow()
  expect(readRefused(JSON.stringify({ entries: [{ ...attempt, reason: undefined, partial: true }] })).entries[0]!.reason).toBe("")
  for (const wrong of [{ reason: "action.permission_denied" }, { reason: undefined }, { partial: true }]) expect(() => readRefused(JSON.stringify({ entries: [{ ...attempt, ...wrong }] }))).toThrow()
  expect(readRefused(JSON.stringify({ entries: [{ ...attempt, id: undefined }] })).entries).toEqual([])
})

test("one change opens with every record it wrote", async () => {
  const entries = [row(change(2, [{ property: "state", masked: false, before: "open", after: "paid" }], { commit: 40, at: 5 * day + 7 })),
    row(change(1, [{ property: "note", masked: true }], { commit: 40, at: 5 * day + 7 }), { objectType: "shop.Item", id: "I-1", partial: true }), row(change(9, [], { commit: 41, at: 5 * day + 7 }))]
  const { asked, open } = cell([new Response(page(entries))])
  const detail = await open("c" + (5 * day + 7) + "-40")
  expect([asked[0]!.get("from"), asked[0]!.get("to")]).toEqual([String(5 * day + 7), String(5 * day + 8)])
  expect(detail).toMatchObject({ state: "ready", receipt: "40", commit: 40, exact: "1970-01-06 00:00:00 UTC", calls: [{ by: "Kim" }],
    records: [{ record: "O-1", lines: [{ before: "open", after: "paid" }] }, { record: "I-1", object: "Item", kind: "created", partial: true, lines: [] }] })
  expect((await cell([new Response(page([]))]).open("c5-1")).state).toBe("gone")
  expect((await cell([new Response(null, { status: 403 })]).open("c5-1")).state).toBe("denied")
  for (const key of ["", "x", "c1", "c99999999999999999-1", "h!!", "h" + btoa("[1,2,3]").replaceAll("=", "")]) expect(readKey(key)).toBeNull()
})

test("a hidden field that changed looks the same as one that did not", async () => {
  const shown = async (fields: unknown[], partial: boolean, kind = 2) => {
    const body = () => new Response(page([row(change(kind, [{ property: "state", masked: false, after: "paid" }, ...fields]), { partial })]))
    const feed = await cell([body()]).load()
    return [{ ...feed, to: 0 }, await cell([body()]).open(feed.days[0]!.rows[0]!.id)]
  }
  for (const partial of [true, false]) for (const kind of [1, 2])
    expect(await shown([{ property: "amount", masked: true }], partial, kind)).toEqual(await shown([], partial, kind))
  const plain = async (partial: boolean) => ({ ...await cell([new Response(page([row(change(2, []), { partial })]))]).load(), to: 0 })
  expect(await plain(true)).toEqual(await plain(false))
})

test("a record with an outcome shows it", () => {
  const review = { ...order, fields: [field("outcome", { kind: "enum" }, { values: { failed: "Failed" } }), field("result", { kind: "text" })] } as unknown as GeneratedObject
  const found = (fields: unknown[]) => outcomeLine(changeLines(readActivity(page([row(change(1, fields))]), all).entries[0]!, review, () => "", new Map(), "en"), review)
  expect(found([{ property: "result", masked: false, after: "x" }, { property: "outcome", masked: false, after: "failed" }])?.after).toBe("Failed")
  expect(found([{ property: "result", masked: false, after: "x" }, { property: "outcome", masked: true }])).toBeUndefined()
})

test("a refusal names the missing duty only when the workspace gives it", async () => {
  const read = (missing: Response) => cell([], auditor, [new Response(JSON.stringify({ entries: [attempt] }))], missing).load({ result: "refused" })
  const answer = (more = {}) => Response.json({ format: "norn-missing-duties/1", revision: "1", missing: [{ action: "shop.close", actor: "user:sam", roles: ["supervisor"] }], ...more })
  expect((await read(answer())).days[0]!.rows[0]).toMatchObject({ needs: "Supervisor", reason: "not_allowed" })
  for (const other of [new Response(null, { status: 403 }), answer({ revision: "2" }), answer({ missing: [] })]) expect((await read(other)).days[0]!.rows[0]!.needs).toBe("")
})

test("the row says the action in the past and the most important change", () => {
  expect(["Close shift", "Apply allocation", "Submit count", "Choose credit", "Frobnicate it"].map(pastAction)).toEqual(["closed shift", "applied allocation", "submitted count", "chose credit", ""])
  const found = lines(change(2, [{ property: "owner", masked: false, before: "a", after: "b" }, { property: "amount", masked: false, before: 1, after: 2 }, { property: "state", masked: false, before: "open", after: "paid" }]))
  expect(leadingLine(found, order)?.id).toBe("amount")
  expect(leadingLine(found, { ...order, lifecycle: { property: "state" } } as unknown as GeneratedObject)?.id).toBe("state")
  expect(leadingLine(lines(change(2, [{ property: "amount", masked: true }])), order)).toBeUndefined()
})

test("each refusal has its own state, and a later one keeps what was read", async () => {
  for (const [status, state] of [[403, "denied"], [413, "wide"], [500, "unavailable"]] as const)
    expect(await cell([new Response(null, { status })]).load()).toMatchObject({ state, days: [] })
  expect(await cell([new Response(null, { status: 409 }), new Response(page([]))]).load()).toMatchObject({ state: "ready", days: [] })
  expect(await cell([new Response(page([hidden], "c1")), new Response(null, { status: 413 })]).load({ pages: 2 }))
    .toMatchObject({ state: "ready", stopped: "wide", days: [{ id: "1970-01-03" }] })
})

test("a record of a built-in app has activity when the runtime can read it", () => {
  const type = (profile: Record<string, unknown>, page: string) => recordedType(workSession(profile, [cashCount]), page)
  expect(type(me, "cash-count")).toBe("treasury.CashAccount")
  expect(type(me, "@inbox")).toBe("")
  expect(type({ ...me, activity: undefined }, "cash-count")).toBe("")
})

test("without the runtime read nothing is asked and no page is offered", async () => {
  const { asked, load } = cell([], { ...me, activity: undefined })
  expect((await load()).state).toBe("unavailable")
  expect(asked).toEqual([])
  const app = { id: "a", title: "A", accent: "indigo", space: "Desk", icon: "list" }
  const pages = (on: boolean) => workNavigation([app], false, undefined, on).workspaces[0]!.pages.map(item => item.id)
  expect(pages(false)).toEqual(["@inbox", "a"])
  expect(pages(true)).toEqual(["@inbox", "a", "@activity"])
  const parameters = ["objectType", "id", "actor", "actionId", "from", "to", "limit", "cursor"].map(name => ({ name, in: "query" }))
  expect(listsActivity({ paths: { "/v1/activity": { get: { parameters } } } })).toBe(true)
  expect(listsActivity({ paths: { "/v1/activity": { get: { parameters: parameters.slice(1) } } } })).toBe(false)
  expect(listsActivity(null)).toBe(false)
  expect(listsRefusals({ paths: { "/v1/activity/refused": { get: { parameters: ["actor", "from", "to", "limit", "cursor"].map(name => ({ name })) } } } })).toBe(true)
  expect(listsRefusals({ paths: { "/v1/activity": { get: { parameters } } } })).toBe(false)
})

const look: ActivityLook = { open: [], top: 0, from: 0, to: 0, sure: true, grouped: true, view: "", by: "", find: "", locale: "en" }
const at = (id: string, time: number, more: Partial<ActivityRow> = {}): ActivityRow => ({ id, kind: "changed", title: id, note: "", at: time, date: "", step: id, group: "shop.Order/O-1", icon: "document", tone: "neutral",
  by: "Kim", action: "", initials: "K", doubt: "", time: "", partial: false, reason: "", needs: "", count: 1, ...more })
const feedOf = (rows: ActivityRow[], more: Partial<ActivityFeed> = {}): ActivityFeed => ({ state: "ready", about: new Map(), stages: [], days: [{ id: "d", near: "", label: "", rows }], more: false, stopped: "", type: "", whole: true, refusals: true,
  from: 100 * day, to: 101 * day, objects: [], actions: [], people: [], ...more })

test("later pages continue from the last one and a refresh starts over", async () => {
  const { asked, load } = cell([new Response(page([row(change(2, []))], "c1")), new Response(page([hidden], "c2")), new Response(page([])), new Response(page([]))])
  expect((await load()).more).toBe(true)
  expect((await load({ pages: 2 })).days).toHaveLength(2)
  expect((await load({ pages: 3 })).days).toHaveLength(2)
  expect((await load({ pages: 3 })).days).toHaveLength(0)
  expect(asked.map(item => item.get("cursor"))).toEqual([null, "c1", "c2", null])
})

test("the strip counts what is listed and a chosen period filters both views", () => {
  const rows = [at("c", 100.8 * day), at("b", 100.5 * day, { kind: "refused" }), at("a", 100.1 * day)]
  const all = activityView(feedOf(rows), look), some = activityView(feedOf(rows), { ...look, from: 100.4 * day, to: 100.6 * day, view: "list" })
  expect(all.strip.bars.reduce((sum, bar) => sum + bar.count, 0)).toBe(3)
  expect(all.strip.bars.reduce((sum, bar) => sum + bar.refused, 0)).toBe(1)
  expect(some.strip).toEqual(all.strip)
  expect([some.count, some.line.rows.filter(item => item.kind === "event").map(item => item.id), some.days[0]!.rows.map(item => item.id)]).toEqual([1, ["b"], ["b"]])
})

test("a time without entries is called quiet only when nothing can be missing", () => {
  const rows = [at("b", 100.9 * day), at("a", 100.1 * day)], quiet = (feed: ActivityFeed, sure = true) => activityView(feed, { ...look, sure }).line.rows.some(item => item.kind === "quiet")
  expect(quiet(feedOf(rows))).toBe(true)
  expect(quiet(feedOf(rows), false)).toBe(false)
  expect(quiet(feedOf(rows, { stopped: "unavailable" }))).toBe(false)
  expect(quiet(feedOf([...rows, at("h", -1, { date: "1970-04-11" })]))).toBe(false)
})

test("the steps on one record are named oldest first", () => {
  const rows = ["closed", "counted", "counted", "opened"].map((step, place) => at("s" + place, 1000 - place, { step }))
  expect(foldTitle(rows, "en")).toBe("O-1: opened, counted, closed")
  expect(foldTitle(rows, "ar")).toBe("O-1: opened، counted، closed")
})

test("ten thousand entries draw only what is near", () => {
  const rows = Array.from({ length: 10000 }, (_, place) => at("e" + place, 100.9 * day - place * 5000, { group: "" })), feed = feedOf(rows)
  const first = activityView(feed, { ...look, view: "list" }), later = activityView(feed, { ...look, top: 300000 })
  expect([first.count, first.cut, first.days[0]!.rows.length]).toEqual([10000, true, 500])
  expect(Math.max(first.line.rows.length, later.line.rows.length)).toBeLessThan(150)
  expect(later.line.from).toBeGreaterThan(290000)
  expect([later.days, later.first]).toEqual([[], "e0"])
})

test("a loaded page stays with its key and an old one is reported as gone", () => {
  const feed = feedOf([at("a", 100.1 * day)]), page = keepFeed(feed)
  expect([page.count, "days" in page, keptView(page.key, look).first]).toEqual([1, false, "a"])
  for (let more = 0; more < 7; more++) keepFeed(feed)
  expect(keptView(page.key, look).count).toBe(1)
  for (let more = 0; more < 8; more++) keepFeed(feed)
  expect(() => keptView(page.key, look)).toThrow("no longer loaded")
})

const step = (commit: number, time: number, before: string | undefined, after: string, final = false): StepLine => ({ id: "c" + commit, final, line: { id: "status", label: "Status", before: before ?? "", after, state: before === undefined ? "set" : "changed" },
  entry: { type: "shop.Order", id: "O-1", day: "", partial: false, changed: ["status"], change: { commit, at: time, kind: before === undefined ? "created" : "changed", attribution: "recorded", calls: [], fields: [{ property: "status", masked: false, before, after }] } } as unknown as StepLine["entry"] })

test("stages run from one status change to the next, and an unknown start or a gap is never filled in", () => {
  const spans = (steps: StepLine[]) => stagesOf(steps).map(({ label, start, end }) => [label, start, end])
  expect(spans([step(2, 20, "open", "counted"), step(1, 10, undefined, "open"), step(3, 30, "counted", "closed", true)])).toEqual([["open", 10, 20], ["counted", 20, 30]])
  expect(spans([step(2, 20, "open", "counted")])).toEqual([["open", null, 20], ["counted", 20, null]])
  expect(spans([step(1, 10, "new", "open"), step(3, 30, "counted", "closed", true)])).toEqual([["new", null, 10]])
})

test("lanes keep the twelve newest records, search by name and name a person only at a handover", () => {
  const rows = Array.from({ length: 14 }, (_, place) => at("e" + place, 100.9 * day - place * day / 100, { group: "" }))
  const about = new Map(rows.map((row, place) => [row.id, { key: "shop.Order/O-" + place, label: "Order O-" + place, icon: "document" }]))
  const wide = { ...look, view: "lanes" }, all = activityView(feedOf(rows, { about }), wide)
  expect([all.lanes.lanes.length, all.lanes.more, all.lanes.lanes[0]!.label]).toEqual([12, 2, "Order O-0"])
  expect(activityView(feedOf(rows, { about }), { ...wide, find: "o-13" }).lanes.lanes.map(lane => lane.label)).toEqual(["Order O-13"])
  expect(activityView(feedOf(rows, { about }), { ...wide, find: "none" }).lanes.ready).toBe(false)
  expect(activityView(feedOf(rows, { about }), { ...wide, by: "person" }).lanes.lanes.map(lane => lane.label)).toEqual(["Kim"])
  const shared = [at("c", 100.9 * day, { by: "Sam", initials: "S" }), at("b", 100.5 * day), at("a", 100.1 * day)], one = { key: "shop.Order/O-1", label: "Order O-1", icon: "document" }
  const lane = activityView(feedOf(shared, { about: new Map(shared.map(row => [row.id, one])), stages: [{ key: one.key, id: "a", label: "Open", start: 100.1 * day, end: null }] }), wide).lanes.lanes[0]!
  expect(lane.stops.map(stop => [stop.kind, stop.id, stop.initials])).toEqual([["bar", "a#stage-0", ""], ["mark", "a", "K"], ["mark", "b", ""], ["mark", "c", "S"]])
})
