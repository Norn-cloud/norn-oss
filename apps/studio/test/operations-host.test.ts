import { afterEach, expect, test } from "bun:test"
import { mkdtemp, mkdir, rm, writeFile } from "node:fs/promises"
import { homedir } from "node:os"
import { join } from "node:path"
import { runOperationsHost } from "../scripts/operations-host.ts"

const root = join(homedir(), ".cache/agent-scratch/norn-operations-host-tests")
const running: Array<{ close: () => Promise<void> }> = []
const scratch: string[] = []

afterEach(async () => {
  await Promise.all(running.splice(0).map(host => host.close()))
  await Promise.all(scratch.splice(0).map(path => rm(path, { recursive: true, force: true })))
  await rm(root, { recursive: true, force: true })
})

async function setup() {
  await mkdir(root, { recursive: true })
  const home = await mkdtemp(join(root, "run-"))
  scratch.push(home)
  const assets = join(home, "assets")
  await mkdir(assets)
  await writeFile(join(assets, "index.html"), "<!doctype html><title>Operations</title>")
  const source = join(import.meta.dir, "../exact/purchasing.norn.ts")
  const config = {
    home: join(home, "state"),
    assets,
    port: 0,
    revision: () => "studio-revision-1",
    users: [
      { id: "operator-1", email: "operator@example.test", name: "Operator", workspaceRoles: {
        "practice-1": ["buyer"],
        "customer-1": ["buyer"],
      } },
      { id: "cashier-1", email: "cashier@example.test", name: "Cashier", workspaceRoles: {
        "practice-1": ["cashier"],
      } },
      { id: "supervisor-1", email: "supervisor@example.test", name: "Supervisor", workspaceRoles: {
        "practice-1": ["supervisor"],
      } },
      { id: "reviewer-1", email: "reviewer@example.test", name: "Reviewer", workspaceRoles: {
        "practice-1": ["reviewer"],
      } },
    ],
    workspaces: [
      { id: "practice-1", name: "Practice", environmentId: "dev", practice: true, sourcePaths: { purchasing: source } },
      { id: "customer-1", name: "Customer", environmentId: "dev", practice: false, sourcePaths: { purchasing: source } },
    ],
  }
  const codes: Array<{ email: string; code: string }> = []
  const host = await runOperationsHost({ ...config, onOtp: value => codes.push(value) })
  running.push(host)
  return { home, host, codes, email: "operator@example.test" }
}

function headers(origin: string, extra: Record<string, string> = {}) {
  return { origin, "sec-fetch-site": "same-origin", ...extra }
}

test("the signed host scopes actors and workspaces, rejects stale writes, and retains commits after restart", async () => {
  const first = await setup()
  const request = (path: string, init: RequestInit = {}) => fetch(first.host.url + path, init)
  const page = await request("/operations/receivables/records/ORD-1045")
  expect(page.status).toBe(200)
  expect(page.headers.get("content-type")).toContain("text/html")
  expect(page.headers.get("cross-origin-resource-policy")).toBe("same-origin")
  expect(page.headers.get("content-security-policy")).toContain("wasm-unsafe-eval")
  expect(page.headers.get("content-security-policy")).not.toContain("'unsafe-eval'")
  expect((await request("/assets/missing.js")).status).toBe(404)
  const unauthenticated = await request("/api/me")
  expect(unauthenticated.status).toBe(401)

  async function login(email: string) {
    const sent = await request("/api/auth/email-otp/send-verification-otp", {
      method: "POST",
      headers: headers(first.host.url, { "content-type": "application/json" }),
      body: JSON.stringify({ email, type: "sign-in" }),
    })
    expect(sent.status).toBe(200)
    const challenge = first.codes.find(value => value.email === email)!
    const signedIn = await request("/api/auth/sign-in/email-otp", {
      method: "POST",
      headers: headers(first.host.url, { "content-type": "application/json" }),
      body: JSON.stringify({ email, otp: challenge.code }),
    })
    expect(signedIn.status).toBe(200)
    return signedIn.headers.get("set-cookie")!.split(";")[0]!
  }
  const cookie = await login(first.email)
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
  const supervisorCookie = await login("supervisor@example.test")
  const supervisorProfile = await request("/api/me", { headers: { cookie: supervisorCookie } }).then(response => response.json())
  const supervisorActivation = await request("/api/workspaces/practice-1/activate", {
    method: "POST",
    headers: headers(first.host.url, { cookie: supervisorCookie, "content-type": "application/json", "x-norn-session": supervisorProfile.sessionPin }),
    body: "{}",
  })
  expect(supervisorActivation.status).toBe(200)
  const supervisorMe = await request("/api/me", { headers: { cookie: supervisorCookie } }).then(response => response.json())
  expect(supervisorMe.assignees).toEqual([{ id: "cashier-1", name: "Cashier" }])

  const query = "orgId=practice-1&environmentId=dev"
  const action = {
    ids: { order: "ORD-1045" },
    input: { customer: "Northwind Trading", placed: "2026-12-06", reported: 20000, reference: "7781", amount: 48200, received: 0 },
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

  const reviewerCookie = await login("reviewer@example.test")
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

  const secondCodes: Array<{ email: string; code: string }> = []
  const recovered = await runOperationsHost({
    home: join(first.home, "state"),
    assets: join(first.home, "assets"),
    port: 0,
    revision: () => "studio-revision-1",
    users: [{ id: "operator-1", email: first.email, name: "Operator", workspaceRoles: { "practice-1": ["buyer"] } }],
    workspaces: [{ id: "practice-1", name: "Practice", environmentId: "dev", practice: true,
      sourcePaths: { purchasing: join(import.meta.dir, "../exact/purchasing.norn.ts") } }],
    onOtp: value => secondCodes.push(value),
  })
  running.push(recovered)
  const relogin = await fetch(recovered.url + "/api/auth/email-otp/send-verification-otp", {
    method: "POST",
    headers: headers(recovered.url, { "content-type": "application/json" }),
    body: JSON.stringify({ email: first.email, type: "sign-in" }),
  })
  expect(relogin.status).toBe(200)
  const newSession = await fetch(recovered.url + "/api/auth/sign-in/email-otp", {
    method: "POST",
    headers: headers(recovered.url, { "content-type": "application/json" }),
    body: JSON.stringify({ email: first.email, otp: secondCodes[0]!.code }),
  })
  const newCookie = newSession.headers.get("set-cookie")!.split(";")[0]!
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
})
