import { afterEach, expect, test } from "bun:test"
import { mkdtemp, mkdir, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { inlineScripts } from "../scripts/script-policy.ts"
import { runOperationsHost, type OperationsHostOptions } from "../scripts/operations-host.ts"

const root = tmpdir()
const running: Array<{ close: () => Promise<void> }> = []
const scratch: string[] = []

afterEach(async () => {
  await Promise.all(running.splice(0).map(host => host.close()))
  await Promise.all(scratch.splice(0).map(path => rm(path, { recursive: true, force: true })))
})

async function setup() {
  const home = await mkdtemp(join(root, "operations-host-"))
  scratch.push(home)
  const assets = join(home, "assets")
  await mkdir(assets)
  await writeFile(join(assets, "index.html"), "<!doctype html><title>Norn Work</title>")
  const source = join(import.meta.dir, "../exact/purchasing.norn.ts")
  const config: OperationsHostOptions = {
    home: join(home, "state"),
    assets,
    port: 0,
    revision: () => "studio-revision-1",
    identity: { kind: "sample" },
    users: [
      { id: "operator-1", name: "Operator", workspaceRoles: {
        "practice-1": ["buyer"],
        "customer-1": ["buyer"],
      } },
      { id: "cashier-1", name: "Cashier", workspaceRoles: {
        "practice-1": ["cashier"],
      } },
      { id: "supervisor-1", name: "Supervisor", workspaceRoles: {
        "practice-1": ["supervisor"],
      } },
      { id: "reviewer-1", name: "Reviewer", workspaceRoles: {
        "practice-1": ["reviewer"],
      } },
    ],
    workspaces: [
      { id: "practice-1", name: "Practice", environmentId: "dev", practice: true, sourcePaths: { purchasing: source } },
      { id: "customer-1", name: "Customer", environmentId: "dev", practice: false, sourcePaths: { purchasing: source } },
    ],
  }
  const host = await runOperationsHost(config)
  running.push(host)
  return { home, host, config }
}

function headers(origin: string, extra: Record<string, string> = {}) {
  return { origin, "sec-fetch-site": "same-origin", ...extra }
}

test("the signed host scopes actors and workspaces, rejects stale writes, and retains commits after restart", async () => {
  const first = await setup()
  const request = (path: string, init: RequestInit = {}) => fetch(first.host.url + path, init)
  const page = await request("/apps/receivables/records/ORD-1045")
  expect(page.status).toBe(200)
  expect(page.headers.get("content-type")).toContain("text/html")
  expect(page.headers.get("cross-origin-resource-policy")).toBe("same-origin")
  expect(page.headers.get("content-security-policy")).toContain("wasm-unsafe-eval")
  expect(page.headers.get("content-security-policy")).not.toContain("'unsafe-eval'")
  expect((await request("/assets/missing.js")).status).toBe(404)
  const unauthenticated = await request("/api/me")
  expect(unauthenticated.status).toBe(401)

  async function enterSample(id: string, base = first.host.url) {
    const chosen = await fetch(base + "/api/demo/actors/" + id, {
      method: "POST", headers: headers(base, { "content-type": "application/json" }), body: "{}",
    })
    expect(chosen.status).toBe(200)
    return chosen.headers.get("set-cookie")!.split(";")[0]!
  }
  expect((await request("/api/demo/actors/operator-1", { method:"POST" })).status).toBe(403)
  expect((await request("/api/demo/actors/missing", {
    method:"POST", headers:headers(first.host.url, { "content-type":"application/json" }),
  })).status).toBe(404)
  const cookie = await enterSample("operator-1")
  const me = await request("/api/me", { headers: { cookie } })
  const profile = await me.json()
  expect(profile.operations).toBe(true)
  expect(profile.organization).toBeNull()
  expect(typeof profile.sessionPin).toBe("string")
  const memberships = await request("/api/workspaces", { headers: { cookie } }).then(response => response.json())
  expect(memberships.workspaces.map((item: { id: string }) => item.id)).toEqual(["practice-1", "customer-1"])
  expect(memberships.workspaces.map((item: { practice: boolean }) => item.practice)).toEqual([true, false])

  const crossOrigin = await request("/api/workspaces/customer-1/activate", {
    method: "POST",
    headers: headers("http://127.0.0.1:8768", { cookie, "content-type": "application/json" }),
    body: "{}",
  })
  expect(crossOrigin.status).toBe(403)

  const activated = await request("/api/workspaces/practice-1/activate", {
    method: "POST",
    headers: headers(first.host.url, { cookie, "content-type": "application/json", "x-norn-session": profile.sessionPin }),
    body: "{}",
  })
  expect(activated.status).toBe(200)
  const active = await request("/api/me", { headers: { cookie } }).then(response => response.json())
  expect(active.organization.id).toBe("practice-1")
  expect(active.practice).toBe(true)
  expect((await request("/api/workspaces/customer-1/activate", {
    method: "POST",
    headers: headers(first.host.url, { cookie, "content-type": "application/json", "x-norn-session": profile.sessionPin }),
    body: "{}",
  })).status).toBe(409)
  const supervisorCookie = await enterSample("supervisor-1")
  const supervisorProfile = await request("/api/me", { headers: { cookie: supervisorCookie } }).then(response => response.json())
  const supervisorActivation = await request("/api/workspaces/practice-1/activate", {
    method: "POST",
    headers: headers(first.host.url, { cookie: supervisorCookie, "content-type": "application/json", "x-norn-session": supervisorProfile.sessionPin }),
    body: "{}",
  })
  expect(supervisorActivation.status).toBe(200)
  const supervisorMe = await request("/api/me", { headers: { cookie: supervisorCookie } }).then(response => response.json())
  expect(supervisorMe.assignees).toEqual([{ principal: "user:cashier-1", name: "Cashier" }])

  const query = "orgId=practice-1&environmentId=dev"
  const report = "/api/host/v1/views/purchasing.balances"
  const hidden = await request(report + "?" + query, { headers:{cookie} })
  expect(hidden.status).toBe(403)
  expect(await hidden.text()).toBe("")
  const decision = await request(report + "/decision?" + query, {
    method:"POST", headers:headers(first.host.url,{cookie,"content-type":"application/json",
      "x-norn-session":active.sessionPin,"x-norn-revision":active.revision}), body:"{}",
  })
  expect(decision.status).toBe(404)
  const action = {
    ids: { order: "ORD-1045" },
    input: { id: "ORD-1045", customer: "Northwind Trading", placed: "2026-12-06", reported: 20000, reference: "7781", amount: 48200, received: 0 },
    idempotencyKey: "seed-ORD-1045",
  }
  const commit = await request("/api/host/v2/actions/purchasing.record_order?" + query, {
    method: "POST",
    headers: headers(first.host.url, { cookie, "content-type": "application/json", "x-norn-revision": active.revision,
      "x-norn-session": active.sessionPin, "x-norn-actor": "forged", "x-norn-roles": "admin", authorization: "Bearer forged" }),
    body: JSON.stringify(action),
  })
  expect(commit.status).toBe(200)
  const receipt = await commit.json()
  expect(receipt.receiptHash).toMatch(/^sha256:[a-f0-9]{64}$/)

  const stale = await request("/api/host/v2/actions/purchasing.record_order?" + query, {
    method: "POST",
    headers: headers(first.host.url, { cookie, "content-type": "application/json", "x-norn-revision": active.revision,
      "x-norn-session": "old-session-pin" }),
    body: JSON.stringify({ ...action, idempotencyKey: "different-intent" }),
  })
  expect(stale.status).toBe(409)

  const reviewerCookie = await enterSample("reviewer-1")
  await request("/api/workspaces/practice-1/activate", {
    method: "POST",
    headers: headers(first.host.url, { cookie: reviewerCookie, "content-type": "application/json",
      "x-norn-session": (await request("/api/me", { headers: { cookie: reviewerCookie } }).then(response => response.json())).sessionPin }),
    body: "{}",
  })
  expect((await request("/api/host/v1/objects/purchasing.Order?limit=200&" + query, {
    headers: { cookie: reviewerCookie },
  })).status).toBe(403)

  const read = () => request("/api/host/v1/objects/purchasing.Order?limit=200&" + query, { headers: { cookie } })
  expect((await read()).status).toBe(200)
  const currentPin = active.sessionPin
  await request("/api/workspaces/customer-1/activate", {
    method: "POST",
    headers: headers(first.host.url, { cookie, "content-type": "application/json",
      "x-norn-session": (await request("/api/me", { headers: { cookie } }).then(response => response.json())).sessionPin }),
    body: "{}",
  })
  const isolated = await request("/api/host/v1/objects/purchasing.Order?limit=200&orgId=customer-1&environmentId=dev", {
    headers: { cookie },
  }).then(response => response.json())
  expect(isolated.records).toHaveLength(0)

  const oldScope = await request("/api/host/v1/objects/purchasing.Order?limit=200&" + query, {
    headers: { cookie, "x-norn-revision": active.revision, "x-norn-session": currentPin },
  })
  expect(oldScope.status).toBe(409)
  await first.host.close()
  running.splice(running.indexOf(first.host), 1)

  const recovered = await runOperationsHost(first.config)
  running.push(recovered)
  expect((await fetch(recovered.url + "/api/me", { headers: { cookie } })).status).toBe(401)
  const newCookie = await enterSample("operator-1", recovered.url)
  await fetch(recovered.url + "/api/workspaces/practice-1/activate", {
    method: "POST",
    headers: headers(recovered.url, { cookie: newCookie, "content-type": "application/json",
      "x-norn-session": (await fetch(recovered.url + "/api/me", { headers: { cookie: newCookie } }).then(response => response.json())).sessionPin }),
    body: "{}",
  })
  const durable = await fetch(recovered.url + "/api/host/v1/objects/purchasing.Order?limit=200&" + query, {
    headers: { cookie: newCookie },
  }).then(response => response.json())
  expect(durable.records.map((row: { id: string }) => row.id)).toContain("ORD-1045")
  const signedInProfile = await fetch(recovered.url + "/api/me", { headers: { cookie: newCookie } }).then(response => response.json())
  const signedOut = await fetch(recovered.url + "/api/auth/sign-out", {
    method: "POST",
    headers: headers(recovered.url, { cookie: newCookie, "content-type": "application/json", "x-norn-session": signedInProfile.sessionPin }),
    body: "{}",
  })
  expect(signedOut.status).toBe(200)
  expect((await fetch(recovered.url + "/api/me", { headers: { cookie: newCookie } })).status).toBe(401)
}, 30_000)

test("an address for another organization is refused, and nothing reads the expected organization and environment headers", async () => {
  const { host } = await setup()
  const real = globalThis.fetch
  const forwarded: Array<{ url: string; authorization: string }> = []
  globalThis.fetch = Object.assign((input: Parameters<typeof fetch>[0], init?: RequestInit) => {
    const url = String(input), authorization = new Headers(init?.headers).get("authorization") ?? ""
    if (!url.startsWith(host.url) && url.includes("/v1/objects/purchasing.Order")) forwarded.push({ url, authorization })
    return real(input, init)
  }, { preconnect: real.preconnect })
  try {
    const chosen = await real(host.url + "/api/demo/actors/operator-1", {
      method: "POST", headers: headers(host.url, { "content-type": "application/json" }), body: "{}" })
    const cookie = chosen.headers.get("set-cookie")!.split(";")[0]!
    const me = await real(host.url + "/api/me", { headers: { cookie } }).then(response => response.json())
    expect((await real(host.url + "/api/workspaces/practice-1/activate", { method: "POST", body: "{}",
      headers: headers(host.url, { cookie, "content-type": "application/json", "x-norn-session": me.sessionPin }) })).status).toBe(200)
    const objects = "/api/host/v1/objects/purchasing.Order?limit=200&orgId="
    const tagged = async (path: string) => (await real(host.url + path, { headers: { cookie } })).headers.get("x-norn-account")
    const account = await real(host.url + "/api/me", { headers: { cookie } }).then(response => response.json())
    expect(account.accountTag).toMatch(/^[a-f0-9]{64}$/)
    expect(me.accountTag).toBeUndefined()
    expect(await tagged(objects + "practice-1&environmentId=dev")).toBe(account.accountTag)
    expect(await tagged(objects + "customer-1&environmentId=dev")).toBeNull()
    const mismatched = { "x-norn-expected-org": "customer-1", "x-norn-expected-env": "other" }
    const atHost = async (org: string, extra: Record<string, string> = {}) =>
      (await real(host.url + objects + org + "&environmentId=dev", { headers: { cookie, ...extra } })).status
    const readings: Record<string, number> = {
      "host, address names another organization": await atHost("customer-1"),
      "host, expected headers name another scope": await atHost("practice-1", mismatched),
    }
    const active = await real(host.url + "/api/me", { headers: { cookie } }).then(response => response.json())
    readings["host, a write whose expected headers name another scope"] = (await real(host.url + "/api/host/v2/actions/purchasing.record_order?orgId=practice-1&environmentId=dev", {
      method: "POST", headers: headers(host.url, { cookie, "content-type": "application/json", "x-norn-revision": active.revision, "x-norn-session": active.sessionPin, ...mismatched }),
      body: JSON.stringify({ ids: { order: "ORD-1046" }, idempotencyKey: "expected-scope",
        input: { id: "ORD-1046", customer: "Northwind Trading", placed: "2026-12-06", reported: 0, reference: "7782", amount: 100, received: 0 } }) })).status
    const [direct] = forwarded
    const atRuntime = async (url: string, extra: Record<string, string> = {}) =>
      (await real(url, { headers: { authorization: direct!.authorization, ...extra } })).status
    readings["runtime, address and headers agree"] = await atRuntime(direct!.url)
    readings["runtime, address names another organization"] = await atRuntime(direct!.url.replace("orgId=practice-1", "orgId=customer-1"))
    readings["runtime, scope header names another organization"] = await atRuntime(direct!.url, { "x-norn-org-id": "customer-1" })
    readings["runtime, expected headers name another scope"] = await atRuntime(direct!.url, mismatched)
    expect(readings).toEqual({
      "host, address names another organization": 403,
      "host, expected headers name another scope": 200,
      "host, a write whose expected headers name another scope": 200,
      "runtime, address and headers agree": 200,
      "runtime, address names another organization": 403,
      "runtime, scope header names another organization": 200,
      "runtime, expected headers name another scope": 200,
    })
  } finally { globalThis.fetch = real }
}, 30_000)

test("a Studio page address survives a reload and nothing else does", async () => {
  const { host } = await setup()
  const status = async (path: string) => (await fetch(host.url + path)).status
  for (const path of ["/studio", "/studio/Apps", "/studio/company/apps", "/studio/company/apps/%2Brecords", "/studio/apps/time-off/workflow",
    "/studio/apps/time-off/workflow/path%2Fpending", "/studio/apps/object%2Fcompany_leave/model"]) expect([path, await status(path)]).toEqual([path, 200])
  for (const path of ["/studio/apps/time-off", "/studio/other/time-off/workflow", "/studio/apps/time-off/workflow/a/b", "/studio/app.js"])
    expect([path, await status(path)]).toEqual([path, 404])
}, 30_000)

test("the page policy admits exactly the inline scripts of the build it serves", async () => {
  const { host, config } = await setup()
  const policy = async () => (await fetch(host.url + "/")).headers.get("content-security-policy")!
  expect(await policy()).toContain("script-src 'self' 'wasm-unsafe-eval';")
  const html = "<script>early()</script><script src=\"/app.js\"></script><script type=\"module\">late()</script>"
  const hashes = inlineScripts(html)
  expect(hashes).toHaveLength(2)
  await writeFile(join(config.assets!, "script-policy.json"), JSON.stringify(hashes))
  expect(await policy()).toContain(`script-src 'self' 'wasm-unsafe-eval' '${hashes[0]}' '${hashes[1]}';`)
  expect(await policy()).not.toContain("script-src 'self' 'unsafe-inline'")
  await writeFile(join(config.assets!, "script-policy.json"), JSON.stringify(["'unsafe-inline'"]))
  expect(await policy()).toContain("script-src 'self' 'wasm-unsafe-eval';")
}, 30_000)
