import { expect, test } from "bun:test"
import { changeLines, currencyAt, loadActivity, readActivity, recordedType, type ActivityEntry, type ActivityQuery } from "../exact/activity.ts"
import type { GeneratedObject } from "../exact/generated-model.ts"
import { workNavigation } from "../exact/workspace-navigation.ts"
import { workSession, type Send } from "../exact/work-session.ts"
import { cashCount } from "../exact/cash-count.ts"
import { listsActivity } from "../scripts/work-reveals.ts"

const day = 86400000
const all = { type: "", id: "", person: "", action: "" }
const change = (version: number, fields: unknown[], more = {}) => ({ version, commit: version + 10, at: 5 * day + version, definitionsVersion: 1,
  kind: version === 1 ? "created" : "changed", attribution: "recorded", actionId: "shop.approve", actor: "user:kim", fields, ...more })
const row = (value: unknown, more = {}) => ({ objectType: "shop.Order", id: "O-1", day: "1970-01-06", partial: false, changedProperties: ["amount"], change: value, ...more })
const hidden = { objectType: "shop.Order", id: "O-1", day: "1970-01-03", partial: true, changedProperties: ["amount"] }
const page = (entries: unknown[], nextCursor?: string) => JSON.stringify({ entries, ...nextCursor ? { nextCursor } : {} })
const field = (key: string, type: object, more = {}) => ({ key, label: key[0]!.toUpperCase() + key.slice(1), type, values: {}, money: null, person: false, ...more })
const order = { type: "shop.Order", label: "Order", fields: [field("amount", { kind: "int" }, { money: { currency: "currency", via: null } }),
  field("currency", { kind: "text" }), field("state", { kind: "enum" }, { values: { open: "Open", paid: "Paid" } }), field("owner", { kind: "text" })] } as unknown as GeneratedObject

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
  expect(lines(change(2, [{ property: "amount", masked: true }]))[0]).toMatchObject({ before: "", after: "", state: "protected" })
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
  for (const entries of [[{ ...valid, day: "1970-01-07" }], [{ ...hidden, partial: false }], [hidden, valid], [row(change(2, [], { actor: undefined }))],
    [row(change(2, [], { attribution: "none" }))], [{ ...valid, objectType: "bad" }]]) expect(() => readActivity(page(entries), all)).toThrow()
  expect(() => readActivity(page([valid]), { ...all, person: "user:sam" })).toThrow()
  expect(() => readActivity(page([hidden]), { ...all, action: "shop.approve" })).toThrow()
  expect(() => readActivity(page([valid]), { ...all, type: "shop.Item" })).toThrow()
})

const installed = { id: "cash-count", title: "Cash count", source: "treasury.CashAccount", definition: "a".repeat(64), size: 12, accent: "indigo",
  bindings: [{ action: "treasury.reconcile_count", scope: "record", after: "record", roles: ["supervisor"], ids: ["account", "count", "review", "variance"], inputs: [] }] }
const me = { user: { id: "kim" }, principal: "user:kim", organization: { id: "company" }, roles: ["supervisor"], environmentId: "sample", practice: false,
  revision: "1", sessionPin: "current", operations: true, operationPages: [installed], activity: "all" }
const query: ActivityQuery = { ...all, period: "", pages: 1, locale: "en" }

function cell(answers: Response[], profile: Record<string, unknown> = me) {
  const asked: URLSearchParams[] = []
  const send: Send = async path => {
    if (path === "/api/me") return Response.json(profile)
    if (path.startsWith("/api/work/people")) return Response.json({ format: "norn-member-names/1", revision: "1", names: { "user:kim": "Kim" } })
    const url = new URL(path, "http://localhost")
    if (url.pathname !== "/api/host/v1/activity") return new Response(null, { status: 404 })
    asked.push(url.searchParams)
    return answers.shift() ?? new Response(null, { status: 500 })
  }
  return { asked, load: (more: Partial<ActivityQuery> = {}) => loadActivity(send, [cashCount], workSession(profile, [cashCount]).pin, { ...query, ...more }) }
}

test("pages follow the cursor and hidden details leave out who and when", async () => {
  const { asked, load } = cell([new Response(page([row(change(2, []))], "c1")), new Response(page([hidden]))])
  const feed = await load({ pages: 2 })
  expect(asked.map(item => item.get("cursor"))).toEqual([null, "c1"])
  expect(feed).toMatchObject({ state: "ready", more: false, people: [{ id: "user:kim", label: "Kim" }] })
  expect(feed.days.map(item => item.rows[0])).toMatchObject([{ by: "Kim", time: "00:00 UTC", title: "Approve" },
    { by: "", time: "", title: "", names: "Amount", partial: true, lines: [] }])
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
})
