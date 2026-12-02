import { afterAll, expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { LIVE_PROTOCOL, LiveHub, LocalCellError, localAccounts, localStudio, readAccounts, readSession, serveLocal, signedAccount, subscribable, type DevSession, type LiveSocket } from "../scripts/local-cell.ts"

const temp = mkdtempSync(join(tmpdir(), "studio-local-"))
afterAll(() => rmSync(temp, { recursive: true, force: true }))

/** A project directory with `norn dev`'s descriptor and token, as the dev host writes them. */
function project(descriptor: Record<string, unknown>, token = "dev-token-1"): string {
  const root = mkdtempSync(join(temp, "project-"))
  mkdirSync(join(root, ".norn"))
  writeFileSync(join(root, "norn.json"), JSON.stringify({ name: "shop" }))
  writeFileSync(join(root, ".norn/dev.json"), JSON.stringify(descriptor))
  writeFileSync(join(root, ".norn/dev.token"), `${token}\n`)
  return root
}

const DESCRIPTOR = { format: "norn-dev/1", url: "http://127.0.0.1:4174", tokenFile: ".norn/dev.token", scope: { orgId: "local", environmentId: "dev" }, actor: "user:dev" }

test("--as reviewer is the descriptor's reviewer, with its own token; a descriptor without one refuses", () => {
  const root = project({ ...DESCRIPTOR, reviewer: { actor: "user:dev+reviewer", tokenFile: ".norn/dev.reviewer.token" } })
  writeFileSync(join(root, ".norn/dev.reviewer.token"), "reviewer-token\n")
  expect(readSession(root, "reviewer")).toEqual({ url: "http://127.0.0.1:4174", token: "reviewer-token", actor: "user:dev+reviewer", as: "reviewer", orgId: "local", environmentId: "dev", project: "shop" })
  expect(() => readSession(project(DESCRIPTOR), "reviewer")).toThrow("names no reviewer")
  expect(() => readSession(project({ ...DESCRIPTOR, reviewer: { actor: "x", tokenFile: "../../t" } }), "reviewer")).toThrow("outside the project")
})

test("--as <actor> is one of the descriptor's named principals, with its token and declared roles (DEV-PRINCIPALS-1)", () => {
  const root = project({ ...DESCRIPTOR, principals: [{ actor: "clerk:a", roles: ["clerk"], tokenFile: ".norn/dev.principal.1.token" }] })
  writeFileSync(join(root, ".norn/dev.principal.1.token"), "clerk-token\n")
  expect(readSession(root, "clerk:a")).toEqual({ url: "http://127.0.0.1:4174", token: "clerk-token", actor: "clerk:a", as: "principal", roles: ["clerk"], orgId: "local", environmentId: "dev", project: "shop" })
  expect(() => readSession(root, "planner:b")).toThrow("names no principal planner:b")
  expect(() => readSession(project({ ...DESCRIPTOR, principals: [{ actor: "x", roles: ["r"], tokenFile: "../../t" }] }), "x")).toThrow("outside the project")
})

test("a token file is read only when it resolves inside the project, symlinks and all", () => {
  const outside = mkdtempSync(join(temp, "outside-"))
  writeFileSync(join(outside, "secret"), "outside-secret\n")
  // Lexically inside `.norn`, really a link to a file outside the project.
  const linkedFile = project(DESCRIPTOR)
  rmSync(join(linkedFile, ".norn/dev.token"))
  symlinkSync(join(outside, "secret"), join(linkedFile, ".norn/dev.token"))
  expect(() => readSession(linkedFile)).toThrow("outside the project")
  // A symlinked directory leading out of the project.
  const linkedDir = project({ ...DESCRIPTOR, principals: [{ actor: "clerk:a", roles: ["clerk"], tokenFile: "linked/secret" }] })
  symlinkSync(outside, join(linkedDir, "linked"))
  expect(() => readSession(linkedDir, "clerk:a")).toThrow("outside the project")
  // A link inside the project still reads; a missing file says so.
  const linkedInside = project(DESCRIPTOR)
  writeFileSync(join(linkedInside, ".norn/real.token"), "inside-token\n")
  rmSync(join(linkedInside, ".norn/dev.token"))
  symlinkSync(join(linkedInside, ".norn/real.token"), join(linkedInside, ".norn/dev.token"))
  expect(readSession(linkedInside).token).toBe("inside-token")
  expect(() => readSession(project({ ...DESCRIPTOR, tokenFile: ".norn/none.token" }))).toThrow("is missing")
})

test("the session is the descriptor's: loopback url, project token, scope, actor and project name", () => {
  expect(readSession(project(DESCRIPTOR))).toEqual({ url: "http://127.0.0.1:4174", token: "dev-token-1", actor: "user:dev", orgId: "local", environmentId: "dev", project: "shop" })
  expect(() => readSession(join(temp, "nowhere"))).toThrow(LocalCellError)
  expect(() => readSession(project({ ...DESCRIPTOR, url: "http://10.0.0.5:4174" }))).toThrow("not a loopback address")
  expect(() => readSession(project({ ...DESCRIPTOR, url: "https://cell.example:443" }))).toThrow("not a loopback address")
  expect(() => readSession(project({ ...DESCRIPTOR, tokenFile: "../../token" }))).toThrow("outside the project")
  expect(() => readSession(project({ ...DESCRIPTOR, format: "norn-dev/2" }))).toThrow("not a norn-dev/1 descriptor")
})

const SESSION: DevSession = { url: "http://127.0.0.1:4174", token: "secret-dev-token", actor: "user:dev", orgId: "local", environmentId: "dev", project: "shop" }
const dist = mkdtempSync(join(temp, "dist-"))
writeFileSync(join(dist, "index.html"), "<!doctype html><head></head><body><div id=root></div></body>")
mkdirSync(join(dist, "assets"))
writeFileSync(join(dist, "assets/app.js"), "console.log(1)")
writeFileSync(join(temp, "outside.txt"), "not the app")

/** The local Studio on port 5180, with a dev host that records what reached it. */
function studio() {
  const seen: { url: string; method: string; authorization: string | null; body: string }[] = []
  const fetcher = (async (input: string | URL | Request, init?: RequestInit) => {
    const headers = new Headers(init?.headers)
    seen.push({ url: String(input), method: init?.method ?? "GET", authorization: headers.get("authorization"), body: init?.body ? new TextDecoder().decode(init.body as ArrayBuffer) : "" })
    return Response.json({ code: "object.not_found" }, { status: 404 })
  }) as typeof fetch
  const call = (path: string, init: RequestInit & { headers?: Record<string, string> } = {}) =>
    localStudio(new Request(`http://127.0.0.1:5180${path}`, { ...init, headers: { host: "127.0.0.1:5180", ...init.headers } }), { dist, port: 5180, session: () => SESSION, fetcher })
  return { seen, call }
}

test("/api/me reports exactly the dev session's actor and scope, never its token", async () => {
  const { call } = studio()
  const response = await call("/api/me")
  const text = await response.text()
  expect(JSON.parse(text)).toEqual({ user: { id: "user:dev", name: "Developer", email: "" }, organization: { id: "local", name: "shop", role: "local developer" }, environmentId: "dev" })
  expect(text).not.toContain("secret-dev-token")
})

test("/api/host/* reaches the dev host as the session, with the path, query, method and body unchanged, and its answer as sent", async () => {
  const { seen, call } = studio()
  const response = await call("/api/host/v1/actions/shop.product.add?orgId=local&environmentId=dev", { method: "POST", headers: { "content-type": "application/json", origin: "http://127.0.0.1:5180" }, body: '{"input":{"price":19.990}}' })
  expect(response.status).toBe(404)
  expect(await response.json()).toEqual({ code: "object.not_found" })
  expect(seen).toEqual([{ url: "http://127.0.0.1:4174/v1/actions/shop.product.add?orgId=local&environmentId=dev", method: "POST", authorization: "Bearer secret-dev-token", body: '{"input":{"price":19.990}}' }])
})

test("/api/questions/* is the Worker's own handler, reading the cell as the session", async () => {
  const { seen, call } = studio()
  const response = await call("/api/questions/catalog")
  expect(response.status).toBeGreaterThanOrEqual(400)
  expect(seen).toEqual([{ url: "http://127.0.0.1:4174/v1/questions:catalog?orgId=local&environmentId=dev", method: "GET", authorization: "Bearer secret-dev-token", body: "" }])
  expect((await call("/api/questions/nothing")).status).toBe(404)
})

test("another site's request, or one for another host name, is refused before anything is forwarded", async () => {
  const { seen, call } = studio()
  expect((await call("/api/host/v1/definitions", { method: "POST", headers: { origin: "https://evil.example" } })).status).toBe(403)
  expect((await call("/api/host/v1/definitions", { headers: { "sec-fetch-site": "cross-site" } })).status).toBe(403)
  expect((await call("/api/me", { headers: { host: "rebound.example:5180" } })).status).toBe(403)
  expect((await call("/api/me", { headers: { host: "127.0.0.1:5181" } })).status).toBe(403)
  expect(seen).toEqual([])
  expect((await call("/api/me", { headers: { host: "localhost:5180", "sec-fetch-site": "same-origin" } })).status).toBe(200)
})

test("other /api routes are not served; the app's files are, and every other path is the app's page", async () => {
  const { seen, call } = studio()
  expect((await call("/api/agent")).status).toBe(404)
  expect((await call("/api/questions")).status).toBe(404)
  expect(await (await call("/assets/app.js")).text()).toBe("console.log(1)")
  expect(await (await call("/sources/canon.Item/demo/item/gold")).text()).toContain("<div id=root>")
  // A path out of the app's directory is not a file of it.
  expect(await (await call("/%2e%2e/outside.txt")).text()).toContain("<div id=root>")
  expect((await call("/", { method: "POST" })).status).toBe(405)
  expect(seen).toEqual([])
})

test("each request is answered as the account its port's signed cookie names, else the startup choice; a write needs the current generation", async () => {
  const root = project({ ...DESCRIPTOR, reviewer: { actor: "user:dev+reviewer", tokenFile: ".norn/dev.reviewer.token" }, principals: [{ actor: "clerk:hana", roles: ["warehouse_clerk"], tokenFile: ".norn/dev.principal.1.token" }] })
  writeFileSync(join(root, ".norn/dev.reviewer.token"), "reviewer-token\n")
  writeFileSync(join(root, ".norn/dev.principal.1.token"), "clerk-token\n")
  const accounts = readAccounts(root)
  expect(accounts).toEqual([
    { as: "developer", actor: "user:dev", label: "Developer", roles: ["local developer"] },
    { as: "reviewer", actor: "user:dev+reviewer", label: "Reviewer", roles: ["local reviewer"] },
    { as: "clerk:hana", actor: "clerk:hana", label: "Hana", roles: ["warehouse_clerk"] },
  ])
  const state = localAccounts(() => readAccounts(root))
  const authorizations: (string | null)[] = []
  const fetcher = (async (_input: string | URL | Request, init?: RequestInit) => { authorizations.push(new Headers(init?.headers).get("authorization")); return Response.json({}) }) as typeof fetch
  const call = (path: string, headers: Record<string, string> = {}, init: RequestInit = {}) =>
    localStudio(new Request(`http://127.0.0.1:5180${path}`, { ...init, headers: { host: "127.0.0.1:5180", ...headers } }), { dist, port: 5180, as: "developer", session: (as) => readSession(root, as), accounts: state, fetcher })
  expect(await (await call("/sources")).text()).toContain('name="norn-local-generation" content="1"')
  const listed = await call("/api/local/accounts")
  const text = await listed.text()
  expect(JSON.parse(text)).toEqual({ current: "developer", generation: "1", accounts })
  expect(text).not.toContain("token")
  const chosen = await call("/api/local/account", { "content-type": "application/json", origin: "http://127.0.0.1:5180" }, { method: "POST", body: JSON.stringify({ as: "clerk:hana" }) })
  expect(await chosen.json()).toEqual({ current: "clerk:hana", generation: "2" })
  expect(await (await call("/index.html")).text()).toContain('name="norn-local-generation" content="2"')
  const cookie = chosen.headers.get("set-cookie")!
  expect(cookie).toEndWith("; Path=/; HttpOnly; SameSite=Strict")
  const jar = { cookie: cookie.split(";")[0]! }
  expect(await (await call("/api/me", jar)).json()).toMatchObject({ user: { id: "clerk:hana", name: "Hana" }, organization: { role: "warehouse_clerk" } })
  await call("/api/host/v1/definitions", jar)
  await call("/api/host/v1/definitions")
  expect(authorizations).toEqual(["Bearer clerk-token", "Bearer dev-token-1"])
  const forged = [
    "norn_local_as_5180=clerk%3Ahana",
    `norn_local_as_5180=${encodeURIComponent(signedAccount(localAccounts(() => accounts), 5180, "clerk:hana"))}`,
    `norn_local_as_5180=${encodeURIComponent(signedAccount(state, 5181, "clerk:hana"))}`,
    `norn_local_as_5181=${encodeURIComponent(signedAccount(state, 5180, "clerk:hana"))}`,
    `norn_local_as_5180=${encodeURIComponent(`clerk:hana.${signedAccount(state, 5180, "developer").split(".")[1]}`)}`,
  ]
  for (const each of forged) expect((await (await call("/api/me", { cookie: each })).json()).user.id).toBe("user:dev")
  const write = (headers: Record<string, string>) => call("/api/host/v1/actions/a?orgId=local&environmentId=dev", { ...jar, "content-type": "application/json", ...headers }, { method: "POST", body: "{}" })
  const stale = await write({ "x-norn-local-generation": "1" })
  expect(stale.status).toBe(409)
  expect(await stale.json()).toEqual({ format: "norn/refusal@2", code: "local.account_changed", message: "The account changed in another tab. Reload to continue as Hana.", explanation: "The account changed in another tab. Reload to continue as Hana.", retryable: false, category: "conflict", reason: null })
  expect((await write({})).status).toBe(409)
  expect(authorizations).toHaveLength(2)
  expect((await write({ "x-norn-local-generation": "2" })).status).toBe(200)
  expect(authorizations).toEqual(["Bearer clerk-token", "Bearer dev-token-1", "Bearer clerk-token"])
  expect((await call("/api/local/account", { "content-type": "application/json" }, { method: "POST", body: JSON.stringify({ as: "planner:gone" }) })).status).toBe(400)
  expect((await call("/api/local/account", { origin: "https://evil.example" }, { method: "POST", body: JSON.stringify({ as: "clerk:hana" }) })).status).toBe(403)
})

test("a stopped norn dev is a 503 that says so", async () => {
  const response = await localStudio(new Request("http://127.0.0.1:5180/api/me", { headers: { host: "127.0.0.1:5180" } }),
    { dist, port: 5180, session: () => { throw new LocalCellError("No running norn dev in /p") } })
  expect(response.status).toBe(503)
  expect(await response.json()).toEqual({ error: "No running norn dev in /p" })
})

/** A socket that records what the hub sent it. */
function socket() {
  const sent: Record<string, unknown>[] = []
  const closed: number[] = []
  const ws: LiveSocket = { send: (data: string) => sent.push(JSON.parse(data)), close: (code?: number) => closed.push(code ?? 0) }
  return { ws, sent, closed }
}

test("live reads: a subscription gets the dev host's GET answer, then only a changed one", async () => {
  let answer = { status: 200, body: '{"total":1}' }
  const asked: string[] = []
  const hub = new LiveHub(async (path) => { asked.push(path); return answer })
  const { ws, sent } = socket()
  hub.open(ws)
  await hub.message(ws, JSON.stringify({ type: "subscribe", id: "objects", path: "/v1/objects/canon.Delivery?orgId=local&environmentId=dev" }))
  expect(asked).toEqual(["/v1/objects/canon.Delivery?orgId=local&environmentId=dev"])
  expect(sent).toEqual([expect.objectContaining({ type: "snapshot", id: "objects", status: 200, body: { total: 1 } })])
  await hub.publish()
  expect(sent).toHaveLength(1)
  answer = { status: 200, body: '{"total":2}' }
  await hub.publish()
  expect(sent).toHaveLength(2)
  expect(sent[1]).toMatchObject({ type: "snapshot", id: "objects", body: { total: 2 } })
  await hub.message(ws, JSON.stringify({ type: "unsubscribe", id: "objects" }))
  answer = { status: 200, body: '{"total":3}' }
  await hub.publish()
  expect(sent).toHaveLength(2)
})

test("live reads: an older read finishing after a newer one never replaces its answer", async () => {
  const pending: ((reply: { status: number; body: string }) => void)[] = []
  const hub = new LiveHub(() => new Promise((done) => { pending.push(done) }))
  const { ws, sent } = socket()
  hub.open(ws)
  const subscribed = hub.message(ws, JSON.stringify({ type: "subscribe", id: "objects", path: "/v1/objects/canon.Delivery" }))
  pending.shift()!({ status: 200, body: '{"total":1}' })
  await subscribed
  // A poll reads total=1, then a write's own read reads total=2 and finishes first.
  const poll = hub.publish()
  const afterWrite = hub.publish()
  const [older, newer] = [pending.shift()!, pending.shift()!]
  newer({ status: 200, body: '{"total":2}' })
  await afterWrite
  older({ status: 200, body: '{"total":1}' })
  await poll
  expect(sent.map((message) => message["body"])).toEqual([{ total: 1 }, { total: 2 }])
  // The next read is still taken.
  const later = hub.publish()
  pending.shift()!({ status: 200, body: '{"total":4}' })
  await later
  expect(sent.at(-1)).toMatchObject({ body: { total: 4 } })
})

test("live reads refuse what the hosted cell refuses, and close on an expired token", async () => {
  expect(subscribable("/v1/subscribe?x=1")).toBeNull()
  expect(subscribable("/api/me")).toBeNull()
  expect(subscribable("/v1/objects/a/../../x")).toBe("/v1/x")
  // Dot segments are resolved before the path is decided.
  expect(subscribable("/v1/x/../subscribe")).toBeNull()
  expect(subscribable("/v1/../../api/me")).toBeNull()
  expect(subscribable("/v1/%2e%2e/api/me")).toBeNull()
  expect(subscribable("/v1/%2E%2E/subscribe")).toBeNull()
  expect(subscribable("/v1/..\\api/me")).toBeNull()
  const hub = new LiveHub(async () => ({ status: 401, body: "{}" }))
  const { ws, sent, closed } = socket()
  hub.open(ws)
  await hub.message(ws, JSON.stringify({ type: "subscribe", id: "bad id!", path: "/v1/objects" }))
  await hub.message(ws, JSON.stringify({ type: "subscribe", id: "live", path: "/v1/subscribe" }))
  await hub.message(ws, JSON.stringify({ type: "poke", id: "x" }))
  expect(sent.map((message) => message["code"])).toEqual(["live.invalid_id", "live.not_subscribable", "live.unknown_message"])
  await hub.message(ws, JSON.stringify({ type: "subscribe", id: "a", path: "/v1/objects" }))
  expect(closed).toEqual([4401])
  expect(hub.size).toBe(0)
})

test("at most eight subscriptions per socket", async () => {
  const hub = new LiveHub(async () => ({ status: 200, body: "{}" }))
  const { ws, sent } = socket()
  hub.open(ws)
  for (let i = 0; i < 9; i++) await hub.message(ws, JSON.stringify({ type: "subscribe", id: `s${i}`, path: `/v1/objects/t${i}` }))
  expect(sent.filter((message) => message["type"] === "snapshot")).toHaveLength(8)
  expect(sent.at(-1)).toMatchObject({ type: "refused", id: "s8", code: "live.too_many_subscriptions" })
})

test("the local Studio's live socket: same-site only, answered as the session, and re-asked after a write it forwarded", async () => {
  let total = 1
  const seen: { url: string; authorization: string | null; method: string }[] = []
  const fetcher = (async (input: string | URL | Request, init?: RequestInit) => {
    seen.push({ url: String(input), authorization: new Headers(init?.headers).get("authorization"), method: init?.method ?? "GET" })
    if ((init?.method ?? "GET") === "POST") { total += 1; return Response.json({ outcome: "committed" }) }
    return Response.json({ total })
  }) as typeof fetch
  const state = localAccounts(() => [{ as: "developer", actor: "user:dev", label: "Developer", roles: [] }, { as: "clerk:a", actor: "clerk:a", label: "A", roles: ["clerk"] }])
  const local = serveLocal({ dist, port: 0, session: (as) => as === "clerk:a" ? { ...SESSION, actor: "clerk:a", token: "clerk-token" } : SESSION, accounts: state, fetcher, intervalMs: 60_000 })
  try {
    const port = local.server.port
    const base = `http://127.0.0.1:${port}`
    // Another site's upgrade is refused before anything is forwarded.
    const crossSite = await fetch(`${base}/api/host/v1/subscribe`, { headers: { upgrade: "websocket", connection: "upgrade", origin: "https://evil.example", "sec-websocket-key": btoa("the sample nonce"), "sec-websocket-version": "13" } })
    expect(crossSite.status).toBe(403)
    expect(seen).toEqual([])
    const ws = new WebSocket(`ws://127.0.0.1:${port}/api/host/v1/subscribe?orgId=local&environmentId=dev`, [LIVE_PROTOCOL])
    const messages: Record<string, unknown>[] = []
    const next = (count: number) => new Promise<void>((done, fail) => {
      let poll: ReturnType<typeof setTimeout> | undefined
      const deadline = setTimeout(() => { clearTimeout(poll); fail(new Error(`waited for ${count} messages: ${JSON.stringify(messages)}`)) }, 5_000)
      const check = () => { if (messages.length >= count) { clearTimeout(deadline); done() } else poll = setTimeout(check, 10) }
      check()
    })
    ws.addEventListener("message", (event) => messages.push(JSON.parse(String(event.data))))
    await new Promise((done) => ws.addEventListener("open", done))
    expect(ws.protocol).toBe(LIVE_PROTOCOL)
    ws.send(JSON.stringify({ type: "subscribe", id: "count", path: "/v1/objects/canon.Delivery?orgId=local&environmentId=dev" }))
    await next(1)
    expect(messages[0]).toMatchObject({ type: "snapshot", id: "count", body: { total: 1 } })
    expect(seen[0]).toEqual({ url: "http://127.0.0.1:4174/v1/objects/canon.Delivery?orgId=local&environmentId=dev", authorization: "Bearer secret-dev-token", method: "GET" })
    const write = await fetch(`${base}/api/host/v1/actions/shop.product.add?orgId=local&environmentId=dev`, { method: "POST", headers: { "content-type": "application/json", origin: base, "x-norn-local-generation": "1" }, body: "{}" })
    expect(write.status).toBe(200)
    await next(2)
    expect(messages[1]).toMatchObject({ type: "snapshot", id: "count", body: { total: 2 } })
    ws.close()
    const clerk = new WebSocket(`ws://127.0.0.1:${port}/api/host/v1/subscribe`, { protocols: [LIVE_PROTOCOL], headers: { cookie: `norn_local_as_${port}=${encodeURIComponent(signedAccount(state, port ?? 0, "clerk:a"))}` } } as unknown as string[])
    const clerkMessages: unknown[] = []
    clerk.addEventListener("message", (event) => clerkMessages.push(JSON.parse(String(event.data))))
    await new Promise((done) => clerk.addEventListener("open", done))
    const before = seen.length
    clerk.send(JSON.stringify({ type: "subscribe", id: "count", path: "/v1/objects/canon.Delivery" }))
    await new Promise<void>((done) => { const check = () => clerkMessages.length > 0 ? done() : setTimeout(check, 10); check() })
    expect(seen.slice(before).map((call) => call.authorization)).toEqual(["Bearer clerk-token"])
    const closed = new Promise<number>((done) => clerk.addEventListener("close", (event) => done(event.code)))
    expect((await fetch(`${base}/api/local/account`, { method: "POST", headers: { "content-type": "application/json", origin: base }, body: JSON.stringify({ as: "developer" }) })).status).toBe(200)
    expect(await closed).toBe(4409)
  } finally { local.stop() }
})
