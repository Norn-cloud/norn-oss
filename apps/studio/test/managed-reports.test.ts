import { expect, test } from "bun:test"
import { cp, mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { cashViews, registerTill } from "../scripts/check-studio-view-pages.ts"
import type { ViewPage, WorkPage } from "../exact/studio-boundary.ts"
import { copyCatalog } from "../scripts/hosted-project.ts"
import { nativeCli } from "../scripts/native-cli.ts"
import { login, studioFixture } from "../scripts/check-studio-authoring.ts"
import { packIds, viewPackIds } from "../scripts/work-sources.ts"

const views = cashViews + `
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
  const snapshot = join(dir, "snapshot")
  await mkdir(snapshot)
  const definitions = join(snapshot,"definitions")
  await mkdir(definitions)
  await cp(join(app, "packs"), join(dir, "packs"), { recursive: true })
  await cp(resolve(app, "../../packs/studio-ui"), join(definitions, "studio-ui"), { recursive: true })
  const domain = join(dir, "packs/app-cash-count/src/cash-desk.norn.ts")
  const updated = (await readFile(domain, "utf8")).replace("{ E, Norn, T }", "{ Agg, E, Norn, T }") + views
  await writeFile(domain, updated)
  const pack = join(dir,"packs/app-cash-count")
  const manifest=join(pack,"studio.json")
  const projection=JSON.parse(await readFile(manifest,"utf8"))
  projection.reports=[{id:"till-report",source:"treasury.CashAccount",file:"cash-desk",screen:"tills"}]
  await writeFile(manifest, JSON.stringify(projection))
  await writeFile(join(pack,"exact/tills.screen.ts"),reportScreen)
  await cp(join(app,"norn.json"),join(dir,"norn.json"))
  copyCatalog(dir, snapshot, nativeCli())
  expect(packIds(definitions)).toContain("app-cash-count")
  expect(viewPackIds(definitions)).toEqual([])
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

test("the installed Cash Count pack exposes a separate report from one checked module with role, restart, and trial enforcement", async () => {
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
    await owner.run("access","person:sam","change",{duty:"cashier"}, "treasury")
    await owner.run("access","person:kim","change",{duty:"supervisor"}, "treasury")

    const unassigned = await owner.get("test", "jo", "cash-count")
    expect(unassigned.controls.map((item: { id: string }) => item.id)).toEqual(["assign"])
    expect(unassigned.notes.join(" ")).toContain("has no role in Cash count yet")
    expect((await owner.get("test", "", "cash-count")).item).toBe("sam")
    expect(await owner.run("test", "jo", "assign", {}, "cash-count")).toMatchObject({ section: "access", item: "person:jo" })
    expect((await owner.get("people", "test:jo", "cash-count")).fields.find((item: { key: string }) => item.key === "user")?.value).toBe("jo")
    expect(await owner.run("people", "test:jo", "back", {}, "cash-count")).toMatchObject({ section: "test", item: "jo" })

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

    await owner.run("access","person:kim","change",{duty:"supervisor"}, "treasury")
    await owner.run("access","person:jo","change",{duty:"supervisor"}, "treasury")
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
