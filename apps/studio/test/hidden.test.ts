import { test } from "bun:test"
import { deepStrictEqual, ok, rejects } from "node:assert/strict"
import { fieldGroups, type SurfaceField } from "../exact/record-surface.ts"
import { buildVersions, type CurrentField } from "../exact/record-versions.ts"
import { installedObjects } from "../exact/objects.ts"
import { readRows } from "../exact/work-session.ts"
import { selectedVersion, versionedReveal } from "../scripts/work-reveals.ts"
import { Arbitrary, between, checkProperty, constantFrom, Effect, literals } from "../../../tools/norn-ts/test/property.ts"

const law = <A>(name: string, inputs: Arbitrary.Arbitrary<A>, holds: (value: A) => void | Promise<void>, runs = 200) =>
  test(name, () => Effect.runPromise(checkProperty(name, inputs, value => Effect.promise(async () => holds(value)), { runs })), 60_000)

const secret = (index: number) => "7731900" + String(index).padStart(3, "0")
const guard = literals(["open", "masked", "withheld"])
const kinds = literals(["text", "int", "decimal", "currency", "enum", "reference", "json", "list", "bool"])
const fields = Arbitrary.array(Arbitrary.all({ guard, kind: kinds }), { minLength: 1, maxLength: 12 })
const raw = (kind: string, text: string): unknown => kind === "int" ? Number(text) : kind === "currency" ? { currency: "USD", minor: Number(text) }
  : kind === "json" ? { note: text } : kind === "list" ? [text] : kind === "reference" ? { id: text, label: text } : text
const digits = (value: unknown) => JSON.stringify(value).replaceAll(",", "").replaceAll(".", "")

law("a masked or withheld field never carries its value or its link", fields, made => {
  const surface: SurfaceField[] = made.map(({ kind }, i) => ({ key: "f" + i, label: "Field", kind }))
  const names = (which: string) => made.flatMap((field, i) => field.guard === which ? ["f" + i] : [])
  const values = Object.fromEntries(made.map(({ kind }, i) => ["f" + i, raw(kind, secret(100 + i))]))
  const links = Object.fromEntries(made.map((_, i) => ["f" + i, { type: "a.B", label: "to " + secret(100 + i) }]))
  const shown = fieldGroups(surface, values, names("masked"), names("withheld"), links).flatMap(group => group.values)
  deepStrictEqual(shown.length, made.length)
  for (const field of shown) {
    const { guard: rule } = made[Number(field.id.slice(1))]!
    deepStrictEqual(field.state, rule === "open" ? "value" : rule)
    if (rule !== "open") deepStrictEqual([field.value, field.linkType, field.linkId, digits(field).includes(secret(100 + Number(field.id.slice(1))))], ["", "", "", false])
  }
})

law("history never fills in a hidden field and never invents a value it does not know",
  Arbitrary.all({ hidden: Arbitrary.array(literals([true, false]), { minLength: 1, maxLength: 5 }), changes: Arbitrary.array(Arbitrary.array(between(0, 4), { maxLength: 4 }), { minLength: 1, maxLength: 8 }) }), ({ hidden, changes }) => {
    const current: CurrentField[] = hidden.map((off, i) => ({ id: "f" + i, label: "F" + i, kind: "text", value: secret(i), state: off ? "hidden" : "value" }))
    const touched = changes.map(list => [...new Set(list.filter(i => i < hidden.length).map(i => "f" + i))])
    const versions = touched.map((changedProperties, i) => ({ version: i + 1, commit: i + 1, logicalTime: 1_700_000_000_000 + i * 60_000, changedProperties })).reverse()
    const { stops } = buildVersions({ objectType: "a.B", id: "x", versions, truncated: false }, "a.B", "x", changes.length, current, [], "en")
    deepStrictEqual(stops.length, changes.length)
    for (const [at, stop] of stops.entries()) for (const field of stop.fields) {
      const index = Number(field.id.slice(1)), later = touched.slice(at + 1).some(list => list.includes(field.id))
      if (hidden[index]) deepStrictEqual([field.state, field.value], ["hidden", ""])
      else deepStrictEqual(field.value, later ? "" : secret(index))
    }
  })

const type = "orders.Order", scope = "one/main"
const row = Arbitrary.all({
  masks: Arbitrary.array(guard, { minLength: 4, maxLength: 4 }), whole: literals(["shown", "shown", "shown", "withheld", "suppressed", "quarantined"]),
  revealable: literals([true, false]),
})
const cell = (made: { masks: readonly string[]; whole: string; revealable: boolean }, at: number) => {
  const pick = (which: string) => made.masks.flatMap((mask, i) => mask === which ? ["p" + i] : [])
  return { id: "r" + at, objectType: type, scope, version: at + 1, withheld: made.whole === "withheld", suppressed: made.whole === "suppressed",
    ...(made.whole === "quarantined" ? { quarantined: true } : {}), withheldProperties: pick("withheld"),
    masked: Object.fromEntries(pick("masked").map(key => [key, { revealable: made.revealable }])),
    values: Object.fromEntries(made.masks.map((_, i) => ["p" + i, secret(at * 10 + i)])) }
}
const rows = Arbitrary.array(row, { maxLength: 6 })
const total = (count: number) => ({ count, approximate: false })

law("a read drops every protected value, says when it is incomplete and offers only allowed reveals", rows, async made => {
  const records = made.map(cell)
  const read = await readRows(async () => JSON.stringify({ objectType: type, records, quarantineCount: 0, next: null, total: total(records.length) }), scope, type)
  const visible = made.map((entry, at) => ({ entry, at })).filter(({ entry }) => entry.whole !== "withheld" && entry.whole !== "suppressed")
  deepStrictEqual(read.rows.map(item => item.values), visible.map(({ entry, at }) =>
    Object.fromEntries(entry.masks.flatMap((mask, i) => mask === "open" ? [["p" + i, secret(at * 10 + i)]] : []))))
  deepStrictEqual(read.rows.map(item => item.revealable), visible.map(({ entry }) => entry.masks.flatMap((mask, i) => mask === "masked" && entry.revealable ? ["p" + i] : [])))
  deepStrictEqual(read.incomplete, visible.length < made.length || visible.some(({ entry }) => entry.masks.includes("withheld")))
})

law("a read refuses records from another place, repeated records and a wrong count",
  Arbitrary.all({ made: Arbitrary.array(row, { minLength: 1, maxLength: 6 }), at: between(0, 5), wrong: literals(["scope", "type", "repeat", "count", "version", "quarantine"]) }), async ({ made, at, wrong }) => {
    const records: Record<string, unknown>[] = made.map(entry => ({ ...entry, whole: "shown" })).map(cell), target = records[at % records.length]!
    if (wrong === "scope") target.scope = "two/main"
    if (wrong === "type") target.objectType = "orders.Other"
    if (wrong === "version") target.version = 0
    if (wrong === "repeat") records.push({ ...target })
    const page = { objectType: type, records, quarantineCount: wrong === "quarantine" ? -1 : 0, next: null, total: total(records.length + (wrong === "count" ? 1 : 0)) }
    await rejects(readRows(async () => JSON.stringify(page), scope, type))
  })

const identity = { user: { id: "reader" }, organization: { id: "one", role: "member" }, environmentId: "main" }
const pin = JSON.stringify({ org: "one", env: "main", user: "reader", role: "member" })
const definitions = { admitted: true, version: 1, receiptSha256: "a".repeat(64), artifacts: [{ kind: "entity", payload: { objectType: { name: type,
  properties: [0, 1, 2, 3].map(i => ({ id: "p" + i, type: { kind: "text" } })) } } }] }

law("the record inspector shows exactly the values its reader may see", rows, async made => {
  const records = made.map(cell)
  const page = await installedObjects(async path => Response.json(path === "/api/me" ? identity : path.startsWith("/api/host/v1/objects/")
    ? { objectType: type, records, quarantineCount: 0 } : definitions), type, pin)
  const text = JSON.stringify(page)
  for (const [at, entry] of made.entries()) for (const [i, mask] of entry.masks.entries())
    deepStrictEqual(text.includes(secret(at * 10 + i)), entry.whole === "shown" && mask === "open")
  deepStrictEqual(page.incomplete, made.some(entry => entry.whole !== "shown"))
})

law("the record inspector refuses a change of person, role or workspace during the read",
  Arbitrary.all({ field: literals(["user", "organization", "role", "environment"]), late: literals([true, false]) }), async ({ field, late }) => {
    const other = field === "user" ? { ...identity, user: { id: "other" } } : field === "environment" ? { ...identity, environmentId: "other" }
      : { ...identity, organization: field === "role" ? { id: "one", role: "viewer" } : { id: "two", role: "member" } }
    let reads = 0
    await rejects(installedObjects(async path => Response.json(path === "/api/me" ? reads++ || !late ? other : identity : path.startsWith("/api/host/v1/objects/")
      ? { objectType: type, records: [], quarantineCount: 0 } : definitions), type, pin))
  }, 40)

const spelled = Arbitrary.flatMap(between(-3, 9), value => constantFrom([String(value), value + ".0", value + "e0", "\"" + value + "\"", "null", "true", value + ".5"]))
law("a reveal is tied to one exact version, in the body and in the header",
  Arbitrary.all({ body: spelled, header: constantFrom(["none", "same", "weak", "bare", "other", "list"]), nested: literals([true, false]) }), ({ body, header, nested }) => {
    const text = nested ? "{\"x\":{\"expectedVersion\":" + body + "}}" : "{\"property\":\"p\",\"expectedVersion\":" + body + "}"
    const tag = { none: undefined, same: "\"" + body + "\"", weak: "W/\"" + body + "\"", bare: body, other: "\"99\"", list: "\"" + body + "\", \"" + body + "\"" }[header]
    const got = selectedVersion(new Headers(tag === undefined ? {} : { "if-match": tag }), new TextEncoder().encode(text))
    deepStrictEqual(got, !nested && /^[1-9]\d*$/.test(body) && (header === "none" || header === "same") ? Number(body) : undefined)
  })

law("reveals are offered only when the runtime takes a version, a property and a retry key",
  Arbitrary.all({ version: literals(["integer", "string", "none"]), minimum: between(0, 2), property: literals([true, false]), key: literals([true, false]), by: literals(["inline", "ref", "lost"]) }), ({ version, minimum, property, key, by }) => {
    const schema = { properties: { ...(version === "none" ? {} : { expectedVersion: { type: version, minimum } }), ...(property ? { property: { type: "string" } } : {}), ...(key ? { idempotencyKey: { type: "string" } } : {}) } }
    const api = { paths: { "/v1/objects/{type}/{id}/reveal": { post: { requestBody: { content: { "application/json": { schema: by === "inline" ? schema : { $ref: "#/components/schemas/" + (by === "ref" ? "D" : "E") } } } } } } },
      components: { schemas: { D: schema } } }
    ok(versionedReveal(api) === (by !== "lost" && version === "integer" && minimum === 1 && property && key))
  })
