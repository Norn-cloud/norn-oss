import { expect, mock, test } from "bun:test"
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { join } from "node:path"
import { Arbitrary, Effect, checkProperty, constantFrom, literals } from "../../../tools/norn-ts/test/property.ts"
import { connectors } from "../exact/connectors.ts"
import { workspace } from "../exact/dashboard.ts"
import { mountedWork, ordinary, sampleOrigin, studioIdentity, trySample } from "../exact/operations.ts"
import { reportKeeper, shownReport } from "../exact/shown-reports.ts"
import { createWorkspaceTab, organizationProfile, probeGuestAccess, sessionResult } from "../exact/workspace-context.ts"
import type { Send } from "../exact/work-session.ts"

const origin = "https://studio.example.test"
const header = "x-norn-workspace-context"
const projection = "x-norn-session-projection"
const discovery = "/api/workspaces?contexts=1"
const user = { id: "operator", name: "Operator", email: "operator@example.test" }
const pin = (id: string | null) => JSON.stringify([user.id, id])
const first = { id: "one", name: "بيت النور", deployment: origin, environmentId: "dev", role: "Owner",
  accessMode: "member", hasCell: true, status: "available", context: "v1.private.first", logo: "/brand/one.svg" }
const second = { ...first, id: "two", name: "Second", context: "v1.private.second", logo: "https://static.example.test/two.png" }
const guest = { ...first, accessMode: "guest", context: "v1.private.guest", role: "" }
const practice = { ...first, accessMode: "practice", environmentId: "trial", context: "v1.private.practice" }
const entries = [first, second, guest, practice]

function tabStorage() {
  const values = new Map<string, string>()
  return { getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => { values.set(key, value) },
    removeItem: (key: string) => { values.delete(key) }, contents: () => [...values.values()].join("") }
}

function server(rows: unknown[] = entries) {
  const calls: { path: string; headers: Headers; method: string }[] = []
  const state = {
    override: undefined as Send | undefined,
    rows,
    active: first.id,
    legacy: false,
  }
  const send: Send = async (path, init) => {
    const headers = new Headers(init.headers)
    const context = headers.get(header)
    calls.push({ path, headers, method: init.method ?? "GET" })
    expect(init).toMatchObject({ credentials: "same-origin", redirect: "error", cache: "no-store" })
    expect(path).not.toContain("v1.private.")
    if (path === discovery || path === "/api/workspaces") {
      expect(context).toBeNull()
      expect([...headers]).toHaveLength(0)
      expect(init.method ?? "GET").toBe("GET")
      return Response.json(state.legacy ? { workspaces: [first, second].map(({ id, name }) => ({ id, name, active: state.active === id })) }
        : { contextVersion: 1, workspaces: state.rows })
    }
    if (path === "/api/auth/sign-out") {
      expect(context).toBeNull()
      expect(init.method).toBe("POST")
      return Response.json({ success: true })
    }
    if (state.legacy && path === "/api/workspaces/two/activate") {
      expect(context).toBeNull()
      expect(init.method).toBe("POST")
      state.active = second.id
      return Response.json({ activeOrganizationId: second.id })
    }
    if (state.override) return state.override(path, init)
    const selected = entries.find(item => context ? item.context === context : item.id === state.active)!
    if (path === "/api/me" || path === "/work/api/me") {
      const { id, name, logo, role, environmentId } = selected
      return Response.json({ user, organization: { id, name, logo, role: role || "reader" }, environmentId,
        sessionBinding: { revision: (id === first.id ? "a" : "b").repeat(64), authMethod: "password" },
        ...(context && path === "/api/me" ? { workspaceContext: context } : {}) })
    }
    if (path === "/api/connectors/status") return Response.json({ gateway: "https://personal.example.test", linked: true })
    return Response.json({ id: selected.id })
  }
  const storage = tabStorage()
  return { calls, state, send, storage, tab: createWorkspaceTab(send, origin, storage) }
}

test("discovery preserves distinct scopes, validates deployment and logos, and keeps missing cells visible", async () => {
  const missing = { ...first, id: "missing", environmentId: null, hasCell: false, context: undefined, status: "unavailable" }
  const unsafe = ["javascript:alert(1)", "data:image/svg+xml,test", "//other.test", "/\\other.test", "http://x.test", "https://user@x.test"]
  const { tab, calls } = server([...entries, missing, { ...first, id: "empty", context: undefined },
    ...["pending", "expired", "revoked"].map(status => ({ ...first, id: status, status })),
    ...unsafe.map((logo, i) => ({ ...first, id: "unsafe-" + i, logo, role: undefined })),
    ...["https://other.test", "http://studio.example.test", origin + "/path", origin + ":8443", undefined]
      .map(deployment => ({ ...first, deployment }))])
  const directory = await tab.directory(pin("one"))
  expect(calls[0]!.path).toBe(discovery)
  expect(directory.direct).toBe(true)
  expect(directory.items).toHaveLength(9 + unsafe.length)
  expect(new Set(directory.items.map(item => item.key)).size).toBe(directory.items.length)
  expect(JSON.stringify(directory)).not.toContain("v1.private.")
  expect(directory.items[0]).toMatchObject({ initials: "با", logo: first.logo, contextNote: "dev · Owner" })
  expect(directory.items[1]!.logo).toBe(second.logo)
  expect(directory.items[2]).toMatchObject({ role: "", accessMode: "guest", status: "unavailable", contextNote: "Guest · Unavailable" })
  await expect(tab.select(pin("one"), directory.items[2]!.key)).rejects.toThrow("Unavailable workspace")
  expect(directory.items[3]!.contextNote).toContain("Practice")
  expect(directory.items[4]).toMatchObject({ active: false, hasCell: false, environment: "", status: "unavailable", contextNote: "Cell unavailable" })
  for (const item of directory.items.slice(4, 9)) {
    expect(item.status).not.toBe("available")
    await expect(tab.select(pin("one"), item.key)).rejects.toThrow("Unavailable workspace")
  }
  for (const item of directory.items.slice(9)) expect(item).toMatchObject({ logo: "", role: "" })
  await expect(tab.select(pin("one"), "one", true)).rejects.toThrow("Unavailable workspace")
  expect(calls.some(call => call.method === "POST")).toBe(false)
})

test("direct A to B to A confirms before exposing a profile, scopes all transports, restores this tab and signs out", async () => {
  const { tab, calls, state, send, storage } = server()
  const directory = await tab.directory(pin("one"))
  let current = pin("one")
  for (const row of [first, second, first]) {
    const key = directory.items[entries.indexOf(row)]!.key
    calls.length = 0
    const switched = await tab.select(current, key)
    expect(switched).toMatchObject({ confirmed: true, direct: true, notice: "" })
    expect(switched.selection).toBeTruthy()
    expect(switched.selection).not.toContain("v1.private.")
    expect(calls.map(call => call.path)).toEqual([discovery, "/api/me"])
    current = pin(row.id)
    const scoped = tab.capture()
    const profile = await studioIdentity(scoped)
    expect(profile).toMatchObject({ pin: current, org: row.name, orgLogo: row.logo, orgMode: "member", orgDirect: true,
      orgTone: directory.items[entries.indexOf(row)]!.tone, orgContext: "dev · Owner" })
    expect(JSON.stringify(profile)).not.toContain("v1.private.")
    expect(await tab.directory(current)).toMatchObject({ selectedKey: key, currentName: row.name, currentLogo: row.logo })
    const work = mountedWork(scoped)
    await work("/api/me", {})
    await work("/api/host/v1/objects", {})
    for (const path of ["/api/host/v1/actions", "/api/connectors/link"]) {
      await scoped(path, { method: "POST", headers: { "content-type": "application/json", "x-norn-expected-org": row.id } })
      const headers = calls.at(-1)!.headers
      expect(headers.get("x-norn-expected-org")).toBe(row.id)
      expect(headers.get("x-norn-expected-env")).toBe(row.environmentId)
      expect(headers.get("content-type")).toBe("application/json")
    }
    await expect(scoped("/api/host/v1/actions", { method: "POST", headers: { "x-norn-expected-env": "other" } })).rejects.toThrow()
    expect(await connectors(scoped, profile.workspacePin)).toMatchObject({ enabled: false, linked: false, apps: [] })
    expect(calls.some(call => call.path.includes("/activate") || call.path.includes("/inventory"))).toBe(false)
    for (const call of calls.filter(call => call.path !== discovery)) {
      expect(call.headers.get(header)).toBe(row.context)
      expect(call.headers.get(projection)).toBe("1")
    }
    expect(storage.contents()).toContain(row.context)
    expect(state.active).toBe("one")
  }
  const restored = createWorkspaceTab(send, origin, storage)
  expect((await studioIdentity(restored.capture())).orgDirect).toBe(true)
  expect(calls.at(-1)!.headers.get(header)).toBe(first.context)
  await restored.select(current, "")
  expect(calls.at(-1)!.path).toBe("/api/auth/sign-out")
  expect(storage.contents()).toBe("")
})

test("one login supports independent tabs, revisions, mode changes and in-flight request fencing", async () => {
  const { tab, send, state } = server()
  const other = createWorkspaceTab(send, origin, tabStorage())
  const { items } = await tab.directory(pin("one"))
  await Promise.all([tab.select(pin("one"), items[0]!.key), other.select(pin("one"), items[1]!.key)])
  const [a, b] = await Promise.all([workspace(tab.capture(), ""), workspace(other.capture(), "")])
  expect(a.active).toMatchObject({ org: "one", revision: "a".repeat(64) })
  expect(b.active).toMatchObject({ org: "two", revision: "b".repeat(64) })
  const pending = Promise.withResolvers<Response>()
  state.override = () => pending.promise
  const late = a.request("/api/host/v1/objects")
  state.override = undefined
  await tab.select(pin("one"), items[3]!.key)
  pending.resolve(Response.json({ previous: "private" }))
  await expect(late).rejects.toThrow("Workspace changed")
  await expect(a.confirm()).rejects.toThrow("Workspace changed")
  await expect(workspace(tab.capture(), a.pin)).rejects.toThrow("Workspace changed")
  expect((await tab.directory(pin("one"))).selectedKey).toBe(items[3]!.key)
  await b.confirm()
})

test("failed confirmation never retries without a context, reveals destination data or persists a stale selection", async () => {
  for (const change of [{ workspaceContext: undefined }, { workspaceContext: first.context }, { organization: first },
    { user: { id: "other" } }, { environmentId: "other" }, { accessMode: "guest" },
    { sessionBinding: undefined }, { sessionBinding: { revision: "bad", authMethod: "password" } }]) {
    const { tab, calls, state, storage } = server()
    const { items } = await tab.directory(pin("one"))
    await tab.select(pin("one"), items[0]!.key)
    state.override = async () => Response.json({ user, organization: second, workspaceContext: second.context, environmentId: "dev",
      sessionBinding: { revision: "b".repeat(64), authMethod: "password" }, ...change })
    calls.length = 0
    await expect(tab.select(pin("one"), items[1]!.key)).rejects.toThrow()
    expect(storage.contents()).not.toContain("v1.private.")
    await expect(studioIdentity(tab.capture())).rejects.toThrow()
    expect(calls.filter(c => c.path === "/api/me").map(c => c.headers.get(header))).toEqual([second.context])
    expect(await tab.directory(pin(null))).toMatchObject({ currentName: "", selectedKey: "" })
  }
})

test("account errors clear the tab, preserve a notice through reload and require explicit rediscovery", async () => {
  for (const [status, code] of [[400, "CONTEXT_INVALID"], [401, "UNAUTHORIZED"], [403, "WORKSPACE_ACCESS_DENIED"],
    [409, "WORKSPACE_CHANGED"], [409, "WORKSPACE_UNAVAILABLE"]] as const) {
    const { tab, calls, send, state, storage } = server()
    const { items } = await tab.directory(pin("one"))
    await tab.select(pin("one"), items[0]!.key)
    calls.length = 0
    state.override = async () => Response.json({ code, message: "private" }, { status })
    await expect(studioIdentity(tab.capture())).rejects.toThrow()
    expect(calls.map(c => c.headers.get(header))).toEqual([first.context])
    expect(tab.recovery()?.reason).toBe(code)
    expect(storage.contents()).not.toContain("v1.private.")
    const next = createWorkspaceTab(send, origin, storage)
    await expect(next.capture()("/api/host/v1/objects", {})).rejects.toThrow()
    state.override = undefined
    const directory = await next.directory(pin(null))
    expect(directory.notice).not.toBe("")
    expect(directory.notice).not.toContain("private")
    expect(directory.items.every(item => !item.active)).toBe(true)
    expect(directory.currentName).toBe("")
    expect(calls.map(c => c.path)).toEqual(["/api/me", discovery])
    await next.select(pin(null), items[1]!.key)
    expect(calls.slice(-2).map(c => c.path)).toEqual([discovery, "/api/me"])
    expect(next.recovery()).toBeUndefined()
  }
})

test("unversioned discovery keeps legacy activation and checks the account again", async () => {
  const { tab, state, calls } = server()
  state.legacy = true
  const directory = await tab.directory(pin("one"))
  expect(directory).toMatchObject({ direct: false, selectedKey: "one" })
  expect(directory.items.every(item => !item.direct)).toBe(true)
  expect(await tab.select(pin("one"), "two")).toEqual({ confirmed: true, direct: false, notice: "", selection: "" })
  expect(calls.filter(c => c.method === "POST").map(c => c.path)).toEqual(["/api/workspaces/two/activate"])
  expect(calls.every(call => !call.headers.has(header))).toBe(true)
  expect(state.active).toBe("two")
})

test("guest access is explicit, scoped, uncached and has a single unavailable state", async () => {
  const now = Math.floor(Date.now() / 1000)
  const proposal = { kind: "proposal", artifactId: "archive.Record.entity", viewId: "archive.summary", version: 2 }
  const grant = { orgId: "org_demo", environmentId: "staging", grantId: "review-1", generation: 1, revision: 1, expiresAt: now + 60,
    scope: proposal }
  const evidence = { kind: "evidence", objectType: "archive.Record", objectId: "entry-1", version: 1, fields: ["reference"] }
  const unavailable = { available: false, reason: "unavailable" }
  let calls = 0
  const probe = (body: unknown, status = 200, orgId = grant.orgId, environmentId = grant.environmentId) => probeGuestAccess(async (path, init) => {
    calls++
    expect(path).toBe("/v1/guest/access?orgId=" + encodeURIComponent(orgId) + "&environmentId=" + encodeURIComponent(environmentId))
    expect(init).toMatchObject({ method: "GET", credentials: "same-origin", cache: "no-store", redirect: "error" })
    expect(new Headers(init.headers).get("cache-control")).toBe("no-store")
    return Response.json(body, { status })
  }, orgId, environmentId)
  expect(await probe(grant)).toEqual({ available: true, ...grant })
  expect(await probe({ ...grant, scope: evidence, revision: 4 })).toEqual({ available: true, ...grant, scope: evidence, revision: 4 })
  expect(calls).toBe(2)
  expect(await probe({ ...grant, environmentId: "prod" }, 200, grant.orgId, "prod")).toEqual(unavailable)
  expect(await probe({ ...grant, environmentId: "prod", scope: evidence }, 200, grant.orgId, "prod"))
    .toEqual({ available: true, ...grant, environmentId: "prod", scope: evidence })
  for (const status of [400, 401, 403, 404, 500]) expect(await probe(grant, status)).toEqual(unavailable)
  for (const invalid of [{ orgId: "other" }, { environmentId: "other" }, { grantId: "" }, { expiresAt: now },
    { expiresAt: now - 1 }, { generation: 0 }, { revision: -1 }, { generation: 1.5 }, { revision: "3" },
    { scope: null }, { scope: {} },
    { scope: { kind: "proposal", artifactId: "archive.Record.entity", viewId: "archive.summary" } },
    { scope: { ...proposal, version: 0 } }, { scope: { ...proposal, version: -1 } }, { scope: { ...proposal, version: 1.5 } },
    { scope: { ...proposal, version: "2" } },
    { scope: { ...evidence, fields: [1] } }])
    expect(await probe({ ...grant, ...invalid })).toEqual(unavailable)
  expect(await probeGuestAccess(async () => new Response("{"), "org_demo", "staging")).toEqual(unavailable)
  expect(await probeGuestAccess(async () => { throw Error("offline") }, "org_demo", "staging")).toEqual(unavailable)
})

function contractShapeKeys(file: string, name: string) {
  const source = readFileSync(join(import.meta.dir, "..", "exact", file), "utf8")
  const match = source.match(new RegExp(`^shape ${name}\\n((?:  .*\\n)+)`, "m"))
  if (!match) throw Error(`Missing shape ${name} in ${file}`)
  return match[1]!.trim().split("\n").map(line => line.trim().split(":")[0]!).sort()
}

test("Exact runtime boundary shapes have exact key sets with zero extra or missing fields", async () => {
  const profileKeys = contractShapeKeys("app-account.contract", "Profile")
  const sessionResultKeys = contractShapeKeys("app-account.contract", "SessionResult")
  const switchResultKeys = contractShapeKeys("registry.contract", "SwitchResult")
  const directoryKeys = contractShapeKeys("registry.contract", "OrganizationDirectory")
  const optionKeys = contractShapeKeys("registry.contract", "OrganizationOption")
  const membershipKeys = contractShapeKeys("work.contract", "Membership")

  const { tab } = server()
  const signedIn = await studioIdentity(tab.capture(), "", origin)
  expect(Object.keys(signedIn).sort()).toEqual(profileKeys)
  expect(Object.values(signedIn).every(v => v !== undefined)).toBe(true)

  const workBody = {
    operations: true, studio: true, practice: false, environmentId: "dev", sessionPin: "pin-1",
    principal: "user:operator", revision: "1",
    user, organization: { id: "one", name: first.name, role: "Owner" },
    roles: ["collector"], operationPages: [],
  }
  const mounted = await studioIdentity(async path => {
    if (path === "/api/me") return Response.json({
      user, organization: { id: "one", name: first.name, role: "Owner", logo: first.logo },
      environmentId: "dev", workspaceContext: first.context, accessMode: "member",
      sessionBinding: { revision: "a".repeat(64), authMethod: "password" },
    })
    if (path === "/work/api/me") return Response.json(workBody)
    return new Response("Not found", { status: 404 })
  }, "", origin)
  expect(Object.keys(mounted).sort()).toEqual(profileKeys)
  expect(mounted.designer).toBe(true)

  const signedOut = await studioIdentity(async () => new Response("Unauthorized", { status: 401 }), "", origin)
  expect(Object.keys(signedOut).sort()).toEqual(profileKeys)
  expect(signedOut.signedOut).toBe(true)

  const sampleProfile = await studioIdentity(async path => path === "/api/me"
    ? Response.json({ operations: true, studio: false, practice: true, environmentId: "sample", sessionPin: "s-1",
      user, organization: null, roles: [], operationPages: [] })
    : new Response("Not found", { status: 404 }), sampleOrigin, origin)
  expect(Object.keys(sampleProfile).sort()).toEqual(profileKeys)
  expect(sampleProfile.sample).toBe(true)
  const sampleSwitch = await trySample(async (path, init) => {
    if (path === "/api/me") return Response.json({ operations: true, user: { id: "sam" }, organization: null })
    if (path === "/api/demo/actors/sam" && init.method === "POST") return Response.json({ ok: true })
    return new Response("Not found", { status: 404 })
  }, "sam")
  expect(Object.keys(sampleSwitch).sort()).toEqual(sessionResultKeys)

  const emptyProfile = { name: "", email: "", org: "", pin: "", signedOut: false, ...ordinary, ...organizationProfile(null) }
  expect(Object.keys(emptyProfile).sort()).toEqual(profileKeys)

  const directDir = await tab.directory(signedIn.pin)
  expect(Object.keys(directDir).sort()).toEqual(directoryKeys)
  for (const item of directDir.items) expect(Object.keys(item).sort()).toEqual(optionKeys)
  const directAccounts = await tab.accounts(signedIn.pin)
  for (const item of directAccounts) expect(Object.keys(item).sort()).toEqual(membershipKeys)
  expect(directAccounts.filter(item => item.name.startsWith(first.name)).map(item => item.name))
    .toEqual([`${first.name} · dev · Owner`, `${first.name} · Practice · trial · Owner`])

  const directSelect = await tab.select(signedIn.pin, directDir.items[1]!.key)
  expect(Object.keys(directSelect).sort()).toEqual(switchResultKeys)
  const sessionSwitch = await tab.select(signedIn.pin, directDir.items[0]!.key, true).then(sessionResult)
  expect(Object.keys(sessionSwitch).sort()).toEqual(sessionResultKeys)

  const legacy = server()
  legacy.state.legacy = true
  const legacyDir = await legacy.tab.directory(pin("one"))
  expect(Object.keys(legacyDir).sort()).toEqual(directoryKeys)
  for (const item of legacyDir.items) expect(Object.keys(item).sort()).toEqual(optionKeys)
  const legacyAccounts = await legacy.tab.accounts(pin("one"))
  for (const item of legacyAccounts) expect(Object.keys(item).sort()).toEqual(membershipKeys)
  const legacySelect = await legacy.tab.select(pin("one"), "two")
  expect(Object.keys(legacySelect).sort()).toEqual(switchResultKeys)
})

type Switcher = Pick<typeof import("../exact/app.ts"), "organizationDirectory" | "selectOrganization" | "switchAccount">
const switches = Arbitrary.all({ by: literals(["selectOrganization", "switchAccount"]), to: constantFrom([first, second]),
  reply: literals(["answered", "refused", "unreachable"]), reports: Arbitrary.array(literals(["north", "south", "east"]), { minLength: 1, maxLength: 3 }) })

test("switching company or account hides every opened report before anything is sent", async () => {
  mock.module("../exact/overview.ts", () => ({ overview: {}, shell: { spaces: [] }, explorer: { palette: [], families: [] }, recordSupport: {},
    shellSupport: {}, hostBindings: {}, limits: {}, sampleMaps: [], sampleOntology: { types: [] }, samplePages: [] }))
  const app: Switcher = await import(["..", "exact", "app.ts"].join("/"))
  const network = globalThis.fetch
  const { send } = server(entries.map(entry => ({ ...entry, deployment: "https://studio.example.invalid" })))
  const answered = (input: Parameters<typeof fetch>[0], init: RequestInit = {}) => {
    const { pathname, search } = new URL(String(input))
    return send(pathname + search, init)
  }
  const serve = (reply: typeof answered) => { globalThis.fetch = Object.assign(reply, { preconnect: network.preconnect }) }
  try {
    serve(answered)
    const keys = new Map((await app.organizationDirectory(pin("one"))).items.map(item => [item.id, item.key]))
    await Effect.runPromise(checkProperty("a switch hides opened reports", switches, ({ by, to, reply, reports }) => Effect.promise(async () => {
      const opened = () => reports.filter(report => shownReport(report))
      let sent = 0
      serve(async (input, init) => {
        sent++
        assert.deepEqual(opened(), [], "A report was still open when the switch was sent")
        if (reply === "unreachable") throw new TypeError("fetch failed")
        if (reply === "refused") return Response.json({}, { status: 403 })
        return answered(input, init)
      })
      const late = reportKeeper()
      for (const report of reports) late(report, "opened")
      assert.deepEqual(opened(), reports)
      const switched = app[by](pin("one"), keys.get(to.id)!)
      assert.deepEqual(opened(), [], "A report stayed open after the switch began")
      const outcome = await Promise.resolve(switched).catch(() => undefined)
      assert(sent > 0, "The switch sent nothing")
      assert.equal(outcome !== undefined, reply === "answered", "The switch ended wrongly: " + JSON.stringify(outcome))
      assert.throws(() => late("north", "late"), /Session changed/)
      assert.deepEqual(opened(), [], "A report opened again after the switch")
    }), { runs: 100, seed: 20261226 }))
  } finally { globalThis.fetch = network }
})

test("window-persisted nonsecret selection marker restores B, fences on revoke or revision change, and clears on sign-out", async () => {
  let rev = "b".repeat(64)
  let revoked = false
  let signedOut = false
  let actorId = user.id
  const makeTransport = (): Send => async (path, init) => {
    const headers = new Headers(init.headers)
    if (signedOut) return new Response("Unauthorized", { status: 401 })
    if (path === discovery) {
      return Response.json({
        contextVersion: 1,
        workspaces: [
          first,
          revoked ? { ...second, status: "revoked", context: undefined } : { ...second, context: rev === "b".repeat(64) ? second.context : "v1.private.second.v2" },
        ],
      })
    }
    if (path === "/api/me") {
      const ctx = headers.get(header)
      if (!ctx) return Response.json({ user: { ...user, id: actorId }, organization: { id: "one", name: first.name, role: "Owner" }, environmentId: "dev", sessionBinding: { revision: "a".repeat(64), authMethod: "password" } })
      if (ctx === first.context) return Response.json({ user: { ...user, id: actorId }, organization: { id: "one", name: first.name, role: "Owner" }, environmentId: "dev", workspaceContext: ctx, accessMode: "member", sessionBinding: { revision: "a".repeat(64), authMethod: "password" } })
      if (!revoked && (ctx === second.context || ctx === "v1.private.second.v2"))
        return Response.json({ user: { ...user, id: actorId }, organization: { id: "two", name: second.name, role: "Owner" }, environmentId: "dev", workspaceContext: ctx, accessMode: "member", sessionBinding: { revision: rev, authMethod: "password" } })
      return Response.json({ code: "WORKSPACE_ACCESS_DENIED", message: "Denied" }, { status: 403 })
    }
    if (path === "/api/auth/sign-out" && init.method === "POST") {
      signedOut = true
      return Response.json({ success: true })
    }
    return new Response("Not found", { status: 404 })
  }

  const firstTab = createWorkspaceTab(makeTransport(), origin, undefined)
  const dir = await firstTab.directory(pin("one"))
  const bKey = dir.items.find(i => i.id === "two")!.key
  const switched = await firstTab.select(pin("one"), bKey)
  expect(switched.confirmed).toBe(true)
  expect(switched.direct).toBe(true)
  expect(switched.selection).not.toContain(second.context)
  expect(switched.selection).toContain(rev)

  const reloaded = createWorkspaceTab(makeTransport(), origin, undefined)
  await reloaded.restore(switched.selection)
  expect(reloaded.recovery()).toBeUndefined()
  expect((await studioIdentity(reloaded.capture(), "", origin)).org).toBe("Second")

  revoked = true
  const afterRevoke = createWorkspaceTab(makeTransport(), origin, undefined)
  await afterRevoke.restore(switched.selection)
  expect(afterRevoke.recovery()).toEqual({ actor: user.id, reason: "WORKSPACE_UNAVAILABLE" })
  await expect(studioIdentity(afterRevoke.capture(), "", origin)).rejects.toThrow()

  revoked = false
  rev = "e".repeat(64)
  const afterReadd = createWorkspaceTab(makeTransport(), origin, undefined)
  await afterReadd.restore(switched.selection)
  expect(afterReadd.recovery()).toEqual({ actor: user.id, reason: "WORKSPACE_CHANGED" })
  await expect(studioIdentity(afterReadd.capture(), "", origin)).rejects.toThrow()
  const reselected = await afterReadd.select(pin(null), bKey)
  expect(reselected.selection).toContain(rev)
  expect(afterReadd.recovery()).toBeUndefined()
  expect((await studioIdentity(afterReadd.capture(), "", origin)).org).toBe("Second")

  actorId = "different-user"
  const wrongUser = createWorkspaceTab(makeTransport(), origin, undefined)
  await wrongUser.restore(reselected.selection)
  expect(wrongUser.recovery()).toEqual({ actor: user.id, reason: "WORKSPACE_CHANGED" })

  actorId = user.id
  const returned = await afterReadd.select(pin("two"), dir.items.find(i => i.id === "one")!.key)
  expect(returned.selection).toContain("a".repeat(64))
  const reloadedA = createWorkspaceTab(makeTransport(), origin, undefined)
  await reloadedA.restore(returned.selection)
  expect((await studioIdentity(reloadedA.capture(), "", origin)).org).toBe(first.name)

  const out = await reloadedA.select(pin("one"), "")
  expect(out.selection).toBe("")
  const afterSignOut = createWorkspaceTab(makeTransport(), origin, undefined)
  await afterSignOut.restore(reselected.selection)
  expect(afterSignOut.recovery()).toEqual({ actor: user.id, reason: "UNAUTHORIZED" })

  signedOut = false
  const mountedWorkTransport: Send = async (path, init) => {
    const headers = new Headers(init.headers)
    if (path === "/work/api/me") {
      const ctx = headers.get(header)
      if (ctx !== "v1.private.second.v2") return Response.json({ code: "WORKSPACE_ACCESS_DENIED" }, { status: 403 })
      return Response.json({
        operations: true, studio: true, practice: false, environmentId: "dev", sessionPin: "work-pin-2",
        principal: "user:" + user.id, revision: "42",
        user, organization: { id: "two", name: second.name, role: "Owner" },
        roles: ["collector"], operationPages: [],
      })
    }
    return makeTransport()(path, init)
  }
  const mountedTab = createWorkspaceTab(mountedWorkTransport, origin, undefined)
  const mountedDir = await mountedTab.directory(pin("one"))
  const mountedSwitch = await mountedTab.select(pin("one"), mountedDir.items.find(i => i.id === "two")!.key)
  const mountedProfile = await studioIdentity(mountedTab.capture(), "", origin)
  expect(mountedProfile).toMatchObject({ org: "Second", designer: true, operations: false, workPin: expect.any(String) })
  const mountedReloaded = createWorkspaceTab(mountedWorkTransport, origin, undefined)
  await mountedReloaded.restore(mountedSwitch.selection)
  expect(mountedReloaded.recovery()).toBeUndefined()
  expect(await studioIdentity(mountedReloaded.capture(), "", origin)).toMatchObject({ org: "Second", designer: true })

  for (const broken of ["{not-json", JSON.stringify({ v: 1, k: bKey, u: user.id, r: "" }),
    JSON.stringify({ v: 1, k: bKey, u: user.id, r: "short" })]) {
    const offlineBroken = createWorkspaceTab(async () => { throw Error("offline") }, origin, undefined)
    await offlineBroken.restore(broken)
    expect(offlineBroken.recovery()).toEqual({ actor: "session", reason: "CONTEXT_INVALID" })
    await expect(studioIdentity(offlineBroken.capture(), "", origin)).rejects.toThrow()
  }
})

test("active-session discovery evicts on revocation or context change without evicting on unchanged or offline reads", async () => {
  let modeState: "ok" | "revoked" | "rotated" | "offline" = "ok"
  const send: Send = async (path, init) => {
    const headers = new Headers(init.headers)
    if (path === discovery) {
      if (modeState === "offline") return new Response("Unavailable", { status: 503 })
      return Response.json({
        contextVersion: 1,
        workspaces: [
          first,
          modeState === "revoked" ? { ...second, status: "revoked", context: undefined }
            : modeState === "rotated" ? { ...second, context: "v1.private.second.v2" }
            : second,
        ],
      })
    }
    if (path === "/api/me") {
      const ctx = headers.get(header)
      if (!ctx) return Response.json({ user, organization: { id: "one", name: first.name, role: "Owner" }, environmentId: "dev", sessionBinding: { revision: "a".repeat(64), authMethod: "password" } })
      if (ctx === second.context && modeState === "ok")
        return Response.json({ user, organization: { id: "two", name: second.name, role: "Owner" }, environmentId: "dev", workspaceContext: ctx, accessMode: "member", sessionBinding: { revision: "b".repeat(64), authMethod: "password" } })
      return Response.json({ code: "WORKSPACE_ACCESS_DENIED" }, { status: 403 })
    }
    return new Response("Not found", { status: 404 })
  }

  const tab = createWorkspaceTab(send, origin, undefined)
  const initial = await tab.directory(pin("one"))
  const bKey = initial.items.find(i => i.id === "two")!.key
  await tab.select(pin("one"), bKey)
  expect(await tab.directory(pin("two"))).toMatchObject({ selectedKey: bKey, notice: "" })
  expect(tab.recovery()).toBeUndefined()

  modeState = "offline"
  await expect(tab.directory(pin("two"))).rejects.toThrow("Workspace directory unavailable")
  expect(tab.recovery()).toBeUndefined()

  modeState = "rotated"
  const rotated = await tab.directory(pin("two"))
  expect(rotated.selectedKey).toBe("")
  expect(rotated.notice).not.toBe("")
  expect(tab.recovery()).toEqual({ actor: user.id, reason: "WORKSPACE_CHANGED" })

  modeState = "ok"
  const tabRevoke = createWorkspaceTab(send, origin, undefined)
  await tabRevoke.select(pin("one"), bKey)
  modeState = "revoked"
  const revoked = await tabRevoke.directory(pin("two"))
  expect(revoked.selectedKey).toBe("")
  expect(revoked.notice).not.toBe("")
  expect(tabRevoke.recovery()).toEqual({ actor: user.id, reason: "WORKSPACE_UNAVAILABLE" })
})
