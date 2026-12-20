import { expect, test } from "bun:test"
import { cp, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { adapters } from "../exact/operations.ts"
import type { ViewPage, WorkPage } from "../exact/studio-boundary.ts"
import { prepareStep, submitStep } from "../exact/work-actions.ts"
import { login, studioFixture } from "../scripts/check-studio-authoring.ts"
import { packIds, viewPackIds } from "../scripts/work-sources.ts"

const views = `
export const managers = Norn.access(treasury, { id: "managers", roles: ["supervisor"] })
export const tills = Norn.view(treasury, {
  id: "tills", from: CashAccount, access: "treasury.managers", groupBy: ["account_kind"],
  select: { kind: row => row.account_kind, amount: Agg.count() },
  orderBy: [{ column: "kind" }], limit: { default: 10, max: 24 },
})
export const balances = Norn.view(treasury, {
  id: "balances", from: CashAccount, groupBy: ["account_kind"],
  select: { kind: row => row.account_kind, low: Agg.min("expected_balance") },
  orderBy: [{ column: "kind" }], limit: { default: 10, max: 24 },
})
export const shared = Norn.view(treasury, {
  id: "shared", from: CashAccount, access: "treasury.cash_operations", groupBy: ["account_kind"],
  select: { kind: row => row.account_kind, amount: Agg.count() },
  orderBy: [{ column: "kind" }], limit: { default: 10, max: 24 },
})
export const unlisted = Norn.view(treasury, {
  id: "unlisted", from: CashAccount, access: "treasury.managers", groupBy: ["currency"],
  select: { currency: row => row.currency, amount: Agg.count() },
  orderBy: [{ column: "currency" }], limit: { default: 10, max: 24 },
})
`

const reportScreen = [
  'import { Norn } from "@norn/authoring/v2"',
  'import { UI } from "@norn/exact-studio/screens"',
  'import { CashAccount, tills, balances, shared } from "../src/cash-desk.norn.ts"',
  'export default Norn.page({',
  '  id: "till-report",',
  '  title: "Till report",',
  '  source: CashAccount,',
  '  accent: "emerald",',
  '  view: [',
  '    UI.metrics(tills, { columns: ["amount"] }),',
  '    UI.metrics(balances, { columns: ["low"] }),',
  '    UI.metrics(shared, { columns: ["amount"] }),',
  '  ],',
  '})',
].join("\n") + "\n"

async function installed(dir: string) {
  const app = resolve(import.meta.dir, "..")
  const definitions = join(dir, "definitions")
  await mkdir(definitions)
  await cp(join(app, "packs"), join(dir, "packs"), { recursive: true })
  await cp(resolve(app, "../../packs/studio-ui"), join(definitions, "studio-ui"), { recursive: true })
  const domain = join(dir, "packs/app-cash-count/src/cash-desk.norn.ts")
  const updated = (await readFile(domain, "utf8")).replace("{ E, Norn, T }", "{ Agg, E, Norn, T }") + views
  await writeFile(domain, updated)
  const reportPack = join(dir, "packs/till-reports")
  await mkdir(join(reportPack, "src"), { recursive: true })
  await mkdir(join(reportPack, "exact"), { recursive: true })
  await writeFile(join(reportPack, "norn.json"), JSON.stringify({
    format: "norn-project/1", name: "till-reports", sources: ["src"],
  }))
  await writeFile(join(reportPack, "studio.json"), JSON.stringify({
    format: "norn-studio-views/1",
    pages: [{ id: "till-report", source: "treasury.CashAccount", file: "cash-desk", screen: "tills" }],
  }))
  await writeFile(join(reportPack, "src/cash-desk.norn.ts"), updated)
  await writeFile(join(reportPack, "exact/tills.screen.ts"), reportScreen)
  const manifest = JSON.parse(await readFile(join(app, "norn.json"), "utf8")) as { sources: string[] }
  manifest.sources = [...manifest.sources, "packs/till-reports/src"]
  await writeFile(join(dir, "norn.json"), JSON.stringify(manifest))
  expect(packIds(definitions)).toContain("app-cash-count")
  expect(packIds(definitions)).not.toContain("till-reports")
  expect(viewPackIds(definitions)).toEqual(["till-reports"])
  return definitions
}

type Client = Awaited<ReturnType<typeof login>>
type Role = "cashier" | "supervisor" | "none" | "trial"
type Profile = {
  revision: string
  roles: string[]
  testing?: { id: string; name: string } | null
  operationPages: WorkPage[]
  viewPages?: ViewPage[]
}

const viewPath = (id: string, org = "company", env = "dev") =>
  `/api/host/v1/views/treasury.${id}?orgId=${org}&environmentId=${env}`

const readView = (client: Client, id: string, revision: string, org = "company", env = "dev") =>
  client.send(viewPath(id, org, env), { headers: { ...client.pin, "x-norn-revision": revision } })

async function check(client: Client, role: Role, expectedDefinition?: string) {
  const meResponse = await client.send("/api/me", {})
  expect(meResponse.status).toBe(200)
  const profile = await meResponse.json() as Profile
  const work = profile.operationPages.find(page => page.id === "cash-count")
  expect(Boolean(work)).toBe(role !== "none")
  expect(work?.widgets).toBeUndefined()
  if (role === "trial") expect(profile.testing).toBeTruthy()
  else expect(profile.testing).toBeNull()
  if (role === "none" || role === "trial") {
    expect(profile.viewPages).toBeUndefined()
  } else {
    const widgets = role === "supervisor"
      ? [
          { kind: "metrics", view: "treasury.tills", columns: ["amount"] },
          { kind: "metrics", view: "treasury.balances", columns: ["low"] },
          { kind: "metrics", view: "treasury.shared", columns: ["amount"] },
        ]
      : [{ kind: "metrics", view: "treasury.shared", columns: ["amount"] }]
    expect(profile.viewPages).toEqual([{
      id: "till-report",
      title: "Till report",
      source: "treasury.CashAccount",
      accent: "emerald",
      definition: expect.stringMatching(/^[0-9a-f]{64}$/),
      widgets,
    }])
    if (expectedDefinition) expect(profile.viewPages?.[0]?.definition).toBe(expectedDefinition)
  }
  for (const name of ["tills", "balances", "shared", "unlisted"] as const) {
    const allowed = (role === "supervisor" && name !== "unlisted") || (role === "cashier" && name === "shared")
    const response = await readView(client, name, profile.revision)
    expect(response.status).toBe(allowed ? 200 : 403)
    if (allowed) {
      const result = await response.json() as { rows: unknown[]; viewId: string }
      expect(result.viewId).toBe("treasury." + name)
      expect(result.rows.length).toBe(1)
      if (name !== "balances") expect(result.rows).toEqual([{ kind: "cash_till", amount: 1 }])
    } else {
      expect(await response.text()).toBe("")
    }
  }
  expect((await readView(client, "shared", profile.revision, "other", "dev")).status).toBe(403)
  expect((await readView(client, "shared", profile.revision, "company", "other")).status).toBe(403)
  const post = await client.send("/api/host/v1/views/treasury.tills/decision?orgId=company&environmentId=dev", {
    method: "POST",
    headers: { ...client.pin, "x-norn-revision": profile.revision },
    body: "{}",
  })
  expect(post.status).toBe(404)
  return { revision: profile.revision, definition: profile.viewPages?.[0]?.definition }
}

async function registerTill(client: Client) {
  const pin = (await client.profile()).workPin
  const queue = await client.queue("", "cash-count")
  const choice = queue.offers.find(offer => offer.id === "register-till")?.choices.items[0]
  expect(choice).toBeDefined()
  const prepared = await prepareStep(client.send, adapters, "cash-count", pin, "", "register-till", choice!.id, queue.stamp)
  expect(prepared.status).toBe("ready")
  const result = await submitStep(client.send, adapters, "cash-count", pin, "", "register-till", choice!.id, prepared.proof)
  expect(result.status).toBe("confirmed")
}

test("managed cash-count exposes a standalone norn-studio-views/1 report with role, restart, and trial enforcement", async () => {
  const dir = await mkdtemp(join(tmpdir(), "studio-managed-reports-"))
  let home = ""
  let host: Awaited<ReturnType<Awaited<ReturnType<typeof studioFixture>>["start"]>> | undefined
  try {
    const definitions = await installed(dir)
    const fixture = await studioFixture(true, definitions)
    home = fixture.home
    host = await fixture.start()
    const owner = await login(host, "alex")
    await owner.run("apps", "+cash-count", "create", { title: "Cash count", space: "Finance" })
    await owner.run("people", "+", "save", { user: "sam", duty: "cashier" }, "treasury")
    await owner.run("people", "+", "save", { user: "kim", duty: "supervisor" }, "treasury")

    await owner.run("test", "kim", "test", {}, "cash-count")
    await check(owner, "trial")
    await owner.run("test", "kim", "stop", {}, "cash-count")

    await owner.release()
    const reviewer = await login(host, "kim")
    await registerTill(reviewer)

    const first = await check(reviewer, "supervisor")
    await check(await login(host, "sam"), "cashier", first.definition)
    await check(owner, "none")

    await owner.run("test", "kim", "test", {}, "cash-count")
    await check(owner, "trial")
    expect((await readView(owner, "tills", first.revision)).status).toBe(409)
    await owner.run("test", "kim", "stop", {}, "cash-count")

    await owner.run("people", "grant:" + JSON.stringify(["kim", "supervisor"]), "save", { user: "jo", duty: "supervisor" }, "treasury")
    await owner.release()
    expect((await readView(reviewer, "tills", first.revision)).status).toBe(409)
    await check(reviewer, "none")

    const nextSupervisor = await login(host, "jo")
    const live = await check(nextSupervisor, "supervisor")

    await nextSupervisor.run("test", "jo", "test", {}, "cash-count")
    await check(nextSupervisor, "trial")
    expect((await readView(nextSupervisor, "tills", live.revision)).status).toBe(409)
    await nextSupervisor.run("test", "jo", "stop", {}, "cash-count")
    await check(nextSupervisor, "supervisor", live.definition)

    await host.close()
    host = undefined
    host = await fixture.start()

    await check(await login(host, "kim"), "none")
    await check(await login(host, "jo"), "supervisor", live.definition)
    await check(await login(host, "sam"), "cashier", live.definition)
  } finally {
    await host?.close()
    if (home) await rm(home, { recursive: true, force: true })
    await rm(dir, { recursive: true, force: true })
  }
}, 90_000)
