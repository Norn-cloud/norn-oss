import { expect, test } from "bun:test"
import { workspaceScope } from "../exact/dashboard.ts"
import { installedCatalog, installedViews, lookupView } from "../exact/installed-views.ts"
import { viewRow } from "../exact/view-present.ts"
import { allowedNativeRoute } from "../scripts/operations-host.ts"

const me = { user: { id: "reader" }, organization: { id: "shop", role: "member" }, environmentId: "dev", sessionPin: "s1", revision: "r1", studioFeatures: { viewLookup: true } }
const identity = JSON.stringify([me.user.id, me.organization.id])
const query = "?orgId=shop&environmentId=dev"
const column = (name: string, ty: object, property = name) => ({ name, ty, value: { kind: "field", path: { property } } })
const text = { kind: "text", maxBytes: 32 }
const select = [column("region", text), column("reference", text), column("note", { kind: "option", inner: text }), column("position", { kind: "int" })]
const view = { viewId: "shop.located", from: "shop.Order", defaultLimit: 1, maxLimit: 20, select }

function catalog(changes: object = {}, unique: unknown = [["note"], ["position"], ["region", "reference"]]) {
  const object = { name: view.from, unique }
  const payload = { objectType: { name: view.from }, extensions: { "norn.v2/1.0.0": { object, views: [{ ...view, ...changes }] } } }
  return { version: 3, receiptSha256: "a".repeat(64), admitted: true,
    artifacts: [{ lifecycle: "draft", scope: { orgId: "shop", environmentId: "dev" }, payload }] }
}

const row = { region: "west", reference: "R2", note: null, position: 2 }
const answer = (rows: object[]) => ({ viewId: view.viewId, snapshotVersion: 17, rows, limit: 1 })
const scope = JSON.stringify([JSON.stringify(workspaceScope(me)), "3", "a".repeat(64)])
const key = [{ id: "reference", value: "R2" }, { id: "region", value: "west" }]

function session(...replies: unknown[]) {
  const calls: [string, RequestInit][] = []
  const send = async (url: string, init: RequestInit) => {
    calls.push([url, init])
    const reply = replies.shift()
    if (reply === undefined) throw Error("Unexpected request")
    return reply instanceof Response ? reply : Response.json(reply)
  }
  return { calls, send }
}

const keyOf = (changes?: object, unique?: unknown) =>
  installedCatalog(JSON.stringify(catalog(changes, unique)), "shop", "dev").views.get(view.viewId)!.key

test("a view offers a lookup only on a complete text key it shows directly", () => {
  expect(keyOf()).toEqual(["region", "reference"])
  expect(keyOf({}, [["region", "reference"], ["reference"]])).toEqual(["reference"])
  expect(keyOf({}, undefined)).toEqual(["region", "reference"])
  expect(keyOf({}, [["region", "secret"]])).toEqual([])
  expect(keyOf({}, [["note"], ["position"], []])).toEqual([])
  expect(keyOf({ joins: [{}] })).toEqual([])
  expect(keyOf({ groupBy: ["region"] })).toEqual([])
  expect(keyOf({ select: [...select, { name: "count", ty: { kind: "int" }, value: { kind: "aggregate", fun: "count" } }] })).toEqual([])
  expect(keyOf({ select: [column("region", text), column("reference", text, "other")] })).toEqual([])
})

test("the page carries the key and a lookup sends exactly that key with the session headers", async () => {
  const page = session(me, catalog(), answer([row]), catalog(), me)
  const [first] = await installedViews(page.send, view.viewId, scope, identity)
  expect(first).toMatchObject({ key: [{ id: "region", label: "Region" }, { id: "reference", label: "Reference" }], atLimit: true })
  const found = session(me, catalog(), answer([row]), catalog(), me)
  const result = await viewRow(found.send, view.viewId, scope, identity, key)
  expect(result.rows[0]!.fields.map(field => field.value)).toEqual(["west", "R2", "", "2"])
  expect(result.atLimit).toBe(false)
  const [url, init] = found.calls[2]!
  expect(url).toBe("/api/host/v1/views/shop.located/lookup" + query)
  expect(init).toMatchObject({ method: "POST", headers: { "x-norn-session": "s1", "x-norn-revision": "r1" }, body: '{"key":{"region":"west","reference":"R2"}}' })
})

test("a missing row, a refusal and a bad key stay distinct from a found row", async () => {
  expect((await viewRow(session(me, catalog(), answer([]), catalog(), me).send, view.viewId, scope, identity, key)).rows).toEqual([])
  const denied = await viewRow(session(me, catalog(), new Response(null, { status: 403 }), catalog(), me).send, view.viewId, scope, identity, key)
  expect(denied).toMatchObject({ denied: true, rows: [] })
  await expect(viewRow(session(me, catalog(), new Response(null, { status: 400 })).send, view.viewId, scope, identity, key)).rejects.toThrow()
  for (const bad of [key.slice(1), [...key, { id: "note", value: "x" }], [key[0]!, { id: "region", value: "" }]])
    await expect(lookupView(session(me, catalog()).send, view.viewId, scope, identity, bad)).rejects.toThrow("Incomplete view key")
  await expect(viewRow(session().send, view.viewId, scope, identity, [])).rejects.toThrow("Missing view key")
  await expect(viewRow(session(me, catalog(), answer([row]), catalog({ defaultLimit: 2 })).send, view.viewId, scope, identity, key))
    .rejects.toThrow("View definitions changed")
})

test("the workspace host relays the lookup and nothing else under a view", () => {
  expect(allowedNativeRoute("POST", "/v1/views/shop.located/lookup")).toBe(true)
  for (const [method, path] of [["GET", "/v1/views/shop.located/lookup"], ["POST", "/v1/views/shop.located"], ["POST", "/v1/views/a/b/lookup"]] as const)
    expect(allowedNativeRoute(method, path)).toBe(false)
})

test("a host that does not offer the lookup shows none and is never asked for it", async () => {
  for (const studioFeatures of [undefined, {}, { viewLookup: false }, { viewLookup: "true" }, { browserTools: true }]) {
    const plain = { ...me, studioFeatures }
    const pin = JSON.stringify([JSON.stringify(workspaceScope(plain)), "3", "a".repeat(64)])
    const page = session(plain, catalog(), answer([row]), catalog(), plain)
    expect((await installedViews(page.send, view.viewId, pin, identity))[0]).toMatchObject({ key: [], atLimit: true, denied: false })
    expect(page.calls.some(([, init]) => init.method === "POST")).toBe(false)
    const asked = session(plain, catalog())
    await expect(viewRow(asked.send, view.viewId, pin, identity, key)).rejects.toThrow("View lookup unavailable")
    expect(asked.calls).toHaveLength(2)
  }
})

test("a host that refuses the route fails the lookup without an answer about the row", async () => {
  for (const status of [404, 405, 501])
    await expect(viewRow(session(me, catalog(), new Response(null, { status })).send, view.viewId, scope, identity, key)).rejects.toThrow()
})
