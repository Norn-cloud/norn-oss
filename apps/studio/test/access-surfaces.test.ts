import { describe, expect, test } from "bun:test"
import { cpSync, existsSync, mkdirSync, mkdtempSync, rmSync } from "node:fs"
import { homedir, tmpdir } from "node:os"
import { join, resolve } from "node:path"
import type { Blueprint } from "../exact/blueprint.ts"
import type { StudioPanel } from "../exact/studio-view.ts"
import type { DraftDomain } from "../exact/studio-schema.ts"
import { accessRelation } from "../exact/access-relation.ts"
import { accessMatrix, people as assignPeople } from "../scripts/studio-access.ts"
import { compileProject, type Compilation } from "../scripts/studio-compile.ts"
import { installedFinance } from "../scripts/studio-finance.ts"
import { form, type Active } from "../scripts/studio-form.ts"
import { dutyChanges } from "../scripts/studio-impact.ts"
import { dutyOf, projectOf } from "../scripts/studio-ontology.ts"
import { makeDesign } from "../scripts/studio-project.ts"
import { securityMarkings, securityPolicies } from "../scripts/studio-security.ts"

const pinned = join(homedir(), ".cache/norn-tools/cli-b60067dbcc")
if (existsSync(join(pinned, "norn")) || !Bun.which("norn", { PATH: process.env.PATH ?? "" }))
  process.env.PATH = pinned + ":" + (process.env.PATH ?? "")

const studioRoot = resolve(import.meta.dir, "..")
const exact = join(studioRoot, "exact")
const target = { id: "company", environmentId: "dev" }
const members = [{ id: "pat", name: "Pat" }, { id: "kim", name: "Kim" }, { id: "sam", name: "Sam" }]
const editor = { id: "pat", publish: true, assign: true }

function panel(app: string, section: string, item = ""): StudioPanel {
  return { app, section, item, stamp: "test", release: "", state: "Draft", stale: false, saved: false, apps: [], tools: [], title: "", caption: "", group: "",
    rows: [], heading: "", description: "", matrices: [], graphs: [], layouts: [], terms: [], vocabulary: [], fields: [], controls: [], notes: [], review: "", testing: "" }
}

async function submit(ctx: Active, section: string, item: string, render: (f: ReturnType<typeof form>, ctx: Active) => void,
  command: string, set: Record<string, string> = {}) {
  const f = form(panel(ctx.app.id, section, item))
  render(f, ctx)
  return f.submit({ command, digest: "", values: f.panel.fields.map(field => set[field.key] ?? field.value) })
}

function withPacks<T>(run: (dir: string) => T): T {
  const base = mkdtempSync(join(tmpdir(), "access-surfaces-"))
  const root = join(base, "project")
  const dir = join(root, "definitions")
  mkdirSync(dir, { recursive: true })
  cpSync(join(studioRoot, "norn.json"), join(root, "norn.json"))
  cpSync(join(studioRoot, "packs"), join(root, "packs"), { recursive: true })
  cpSync(resolve(studioRoot, "../../packs/studio-ui"), join(dir, "studio-ui"), { recursive: true })
  try { return run(dir) } finally { rmSync(base, { recursive: true, force: true }) }
}

const prior = (project: Blueprint, compiled: Compilation) =>
  ({ relation: accessRelation(JSON.parse(compiled.artifacts)), finance: installedFinance(project, JSON.parse(compiled.artifacts)) })

async function auditedRequests() {
  const app = makeDesign("records", "Requests", "Operations", "requests")
  const project = projectOf([app])
  const ctx: Active = { dir: exact, project, people: members, editor, app }
  await submit(ctx, "markings", "+", securityMarkings, "save", { label: "Private name", key: "private_name", "field:Record:name": "yes" })
  await submit(ctx, "security", "+role", securityPolicies, "create-role", { label: "Auditor", key: "auditor" })
  await submit(ctx, "security", "+policy", securityPolicies, "create-policy", { label: "Audit", key: "audit" })
  await submit(ctx, "security", "policy:audit", securityPolicies, "save", {
    [`act:auditor:${app.source}.approve`]: "yes", "reveal:auditor:private_name": "yes",
  })
  await submit(ctx, "people", "+", assignPeople, "save", { user: "pat", duty: "auditor" })
  return { app, project, ctx }
}

describe("People and Duties render the compiled access relation", () => {
  test("a record app shows Pat's approve, read and reveal from an authored policy", async () => {
    const { app, project, ctx } = await auditedRequests()
    expect(project.assignments).toContainEqual({ user: "pat", duty: "auditor" })
    const matrix = accessMatrix(ctx, "people")
    const pat = matrix.rows.find(row => row.id === "user:pat")!
    const state = (id: string) => pat.cells[matrix.actions.findIndex(action => action.id === id)]?.state
    expect(pat.detail).toContain("Auditor")
    expect(state(app.source + ".approve")).toBe("granted")
    expect(state("read:" + app.source + ".Record")).toBe("granted")
    expect(state("reveal:" + app.source + ".private_name")).toBe("granted")
    expect(state(app.source + ".create")).toBe("none")
    expect(accessMatrix(ctx, "roles").rows.map(row => row.id)).toContain("role:company:auditor")
  }, 120_000)

  test("a cash-count pack shows the supervisor's conditional close_shift as constrained", () => {
    withPacks(dir => {
      const cash = makeDesign("cash-count", "Cash count", "Finance", "")
      const project = projectOf([cash], [{ user: "sam", duty: dutyOf(cash, "supervisor") }, { user: "kim", duty: dutyOf(cash, "cashier") }])
      const ctx: Active = { dir, project, people: members, editor, app: cash }
      const matrix = accessMatrix(ctx, "people")
      const column = matrix.actions.findIndex(action => action.id === "treasury.close_shift")
      const sam = matrix.rows.find(row => row.id === "user:sam")!.cells[column]!
      expect(sam.state).toBe("constrained")
      expect(sam.detail).toContain("the caller is not the person in Assigned Cashier")
      expect(matrix.rows.find(row => row.id === "user:kim")!.cells[column]!.state).toBe("none")
      const open = matrix.actions.findIndex(action => action.id === "treasury.open_shift")
      expect(matrix.rows.find(row => row.id === "user:sam")!.cells[open]!.state).toBe("granted")
      const roles = accessMatrix(ctx, "roles")
      expect(roles.rows.find(row => row.id === "role:supervisor")!.cells[column]!.state).toBe("constrained")
    })
  }, 120_000)
})

const text = { kind: "text", maxBytes: 120 } as const
function inventory(readers: string[]): Blueprint {
  const project = projectOf([])
  project.duties.push({ id: "duty_clerk", label: "Clerk" }, { id: "duty_auditor", label: "Auditor" })
  const domain: DraftDomain = { namespace: "inventory", version: "1.0.0", scope: ["org", "environment"], access: "inventory.reader", readerRoles: readers,
    objects: [{ name: "Parcel", fields: [{ name: "id", type: text }, { name: "code", type: text }, { name: "label", type: text }], links: [], implements: ["canon.Catalog"], unique: [["code"]], ownedRows: [] }],
    interfaces: [], settings: [], declarations: [
      { kind: "action", id: "approve", spec: { commands: [], bindings: [{ name: "parcel", mode: "pin", object: "Parcel" }], inputs: [], writes: [],
        guards: [], links: [], ownedRows: [], timers: [], transfers: [] } },
      { kind: "policy", id: "reader", spec: { label: "Reader", readers: [], grants: [{ role: "duty_auditor", action: "inventory.approve" }], reveal: [], declassify: [] } },
    ] }
  project.domains = [domain]
  return project
}

describe("Release review lists capability changes from the compiled access relation", () => {
  test("a typed member gains the domain's actions and reads", () => {
    const live = inventory([])
    const draft = inventory(["duty_clerk"])
    const before = compileProject(exact, target, live, members)
    const after = compileProject(exact, target, draft, members)
    expect(dutyChanges(live, draft, prior(live, before), after)).toEqual(expect.arrayContaining([
      { role: "duty_clerk", capability: "run inventory.approve", change: "gained" },
      { role: "duty_clerk", capability: "read inventory.Parcel", change: "gained" },
    ]))
  }, 120_000)

  test("a person gains a pack action through a group with no policy change", () => {
    withPacks(dir => {
      const cash = makeDesign("cash-count", "Cash count", "Finance", "")
      const live = projectOf([cash])
      live.groups = [{ key: "leads", label: "Leads", members: ["sam"], duties: [dutyOf(cash, "supervisor")] }]
      const draft = structuredClone(live)
      draft.groups![0]!.members.push("kim")
      const compiled = compileProject(dir, target, live, members)
      expect(compileProject(dir, target, draft, members).artifacts).toBe(compiled.artifacts)
      const changes = dutyChanges(live, draft, prior(live, compiled), compiled, compiled.pages)
      expect(changes).toContainEqual({ role: "person kim", capability: "run treasury.open_shift", change: "gained" })
      expect(changes).toContainEqual({ role: "person kim", capability: "run treasury.close_shift only when the actor is not assigned_cashier_id", change: "gained" })
      expect(changes.every(change => change.role === "person kim" && change.change === "gained")).toBe(true)
    })
  }, 120_000)

  test("an unchanged draft lists no capability changes", async () => {
    const { project } = await auditedRequests()
    const compiled = compileProject(exact, target, project, members)
    expect(dutyChanges(project, project, prior(project, compiled), compiled, compiled.pages)).toEqual([])
  }, 120_000)
})
