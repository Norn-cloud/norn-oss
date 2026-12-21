import { describe, expect, test } from "bun:test"
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import type { Blueprint, SharedPage } from "../exact/blueprint.ts"
import { cashCount } from "../exact/cash-count.ts"
import { boundFinanceAdapter } from "../exact/finance-adapter.ts"
import type { ViewWidget } from "../exact/view-widgets.ts"
import { validatePage, type WorkPage } from "../exact/work-pages.ts"
import { compileProject, type Compilation } from "../scripts/studio-compile.ts"
import { installedFinance } from "../scripts/studio-finance.ts"
import { dutyChanges, type PriorAccess } from "../scripts/studio-impact.ts"
import { accessRelation } from "../exact/access-relation.ts"
import { projectOf } from "../scripts/studio-ontology.ts"
import { makeDesign } from "../scripts/studio-project.ts"

const studioRoot = resolve(import.meta.dir, "..")
const target = { id: "company", environmentId: "dev" }
const people = [{ id: "sam", name: "Sam" }, { id: "kim", name: "Kim" }]

const extraViews = `
export const managers = Norn.access(treasury, { id: "managers", roles: ["supervisor"] })
export const tellers = Norn.access(treasury, { id: "tellers", roles: ["cashier"] })
export const joint = Norn.access(treasury, {
  id: "joint",
  roles: ["cashier", "supervisor"],
  reveal: {
    cashier: ["treasury.closure_seal"],
    supervisor: ["treasury.blind_count"],
  },
})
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
export const cashierOnly = Norn.view(treasury, {
  id: "cashier_only", from: CashAccount, access: "treasury.tellers", groupBy: ["account_kind"],
  select: { kind: row => row.account_kind, amount: Agg.count() },
  orderBy: [{ column: "kind" }], limit: { default: 10, max: 24 },
})
export const jointBalances = Norn.view(treasury, {
  id: "joint_balances", from: CashAccount, access: "treasury.joint", groupBy: ["closed_by"],
  select: { closed_by: row => row.closed_by, low: Agg.min("expected_balance") },
  orderBy: [{ column: "closed_by" }], limit: { default: 10, max: 24 },
})
`

const tillsMetrics: ViewWidget = { kind: "metrics", view: "treasury.tills", columns: ["amount"] }
const tillsChart: ViewWidget = { kind: "chart", view: "treasury.tills", label: "kind", value: "amount", chartKind: "bar" }
const balancesMetrics: ViewWidget = { kind: "metrics", view: "treasury.balances", columns: ["low"] }
const sharedMetrics: ViewWidget = { kind: "metrics", view: "treasury.shared", columns: ["amount"] }
const cashierOnlyMetrics: ViewWidget = { kind: "metrics", view: "treasury.cashier_only", columns: ["amount"] }
const jointBalancesMetrics: ViewWidget = { kind: "metrics", view: "treasury.joint_balances", columns: ["low"] }

function withCashWorkspace<T>(run: (ctx: {
  dir: string
  setDomain: (extra: string) => void
}) => T): T {
  const base = mkdtempSync(join(tmpdir(), "view-impact-test-"))
  const root = join(base, "project")
  const dir = join(root, "definitions")
  mkdirSync(dir, { recursive: true })
  cpSync(join(studioRoot, "norn.json"), join(root, "norn.json"))
  cpSync(join(studioRoot, "packs"), join(root, "packs"), { recursive: true })
  cpSync(resolve(studioRoot, "../../packs/studio-ui"), join(dir, "studio-ui"), { recursive: true })
  const domainPath = join(root, "packs/app-cash-count/src/cash-desk.norn.ts")
  const baseDomain = readFileSync(domainPath, "utf8")
  const setDomain = (extra: string) => {
    const source = extra
      ? baseDomain
        .replace("{ E, Norn, T }", "{ Agg, E, Norn, T }")
        .replace("closed_by: CashPrincipal,", 'closed_by: T.protected("treasury.closure_seal", CashPrincipal),') + extra
      : baseDomain
    writeFileSync(domainPath, source)
  }
  try {
    return run({ dir, setDomain })
  } finally {
    rmSync(base, { recursive: true, force: true })
  }
}

function cashProject(): Blueprint {
  return projectOf([makeDesign("cash-count", "Cash count", "Finance", "")])
}

function financePolicy(project: Blueprint, compiled: Compilation) {
  return installedFinance(project, JSON.parse(compiled.artifacts))
}

function prior(project: Blueprint, compiled: Compilation, finance = financePolicy(project, compiled)): PriorAccess {
  return { relation: accessRelation(JSON.parse(compiled.artifacts)), finance }
}

function surface(id: string, role: string): SharedPage {
  return {
    id,
    title: id,
    space: "Finance",
    accent: "emerald",
    icon: "chart",
    size: 12,
    role,
    view: "",
    titleField: "",
    summaryField: "",
    blocks: [],
  }
}

function withWidgets(project: Blueprint, compiled: Compilation, byPage: Record<string, readonly ViewWidget[]>): Compilation {
  const object = project.objects.find(item => item.kind === "cash-count")!
  const adapter = boundFinanceAdapter(cashCount, object)
  const pages = compiled.pages.map(page => {
    const widgets = byPage[page.id]
    const { widgets: _ignored, ...rest } = page
    const raw = widgets?.length ? { ...rest, widgets: [...widgets] } : rest
    return validatePage(raw, { ...adapter, id: page.id })
  })
  return { ...compiled, pages }
}

describe("dutyChanges widget view capabilities", () => {
  test("reports added, deduplicated, and lost widget view capabilities while preserving no-report behavior", () => {
    withCashWorkspace(({ dir, setDomain }) => {
      const project = cashProject()
      const baseCompiled = compileProject(dir, target, project, people)
      const basePolicy = prior(project, baseCompiled)

      expect(dutyChanges(project, project, basePolicy, baseCompiled)).toEqual([])
      expect(dutyChanges(project, project, basePolicy, baseCompiled, baseCompiled.pages)).toEqual([])

      setDomain(extraViews)
      const viewsCompiled = compileProject(dir, target, project, people)
      const withFourWidgets = withWidgets(project, viewsCompiled, {
        "cash-count": [tillsMetrics, tillsChart, balancesMetrics, sharedMetrics],
      })
      const withWidgetsPolicy = prior(project, withFourWidgets)

      expect(dutyChanges(project, project, basePolicy, withFourWidgets, baseCompiled.pages)).toEqual([
        { role: "cashier", capability: "reveal treasury.closure_seal", change: "gained" },
        { role: "cashier", capability: "view treasury.shared", change: "gained" },
        { role: "supervisor", capability: "view treasury.balances", change: "gained" },
        { role: "supervisor", capability: "view treasury.shared", change: "gained" },
        { role: "supervisor", capability: "view treasury.tills", change: "gained" },
        { role: "treasury.CashAccount.closed_by", capability: "now marked treasury.closure_seal", change: "lost" },
      ])

      expect(dutyChanges(project, project, withWidgetsPolicy, withFourWidgets, withFourWidgets.pages)).toEqual([])

      const dedupedWidgets = withWidgets(project, viewsCompiled, {
        "cash-count": [tillsMetrics, balancesMetrics, sharedMetrics],
      })
      expect(dutyChanges(project, project, withWidgetsPolicy, dedupedWidgets, withFourWidgets.pages)).toEqual([])

      setDomain(extraViews.replace('access: "treasury.cash_operations"', 'access: "treasury.managers"'))
      const restrictedCompiled = withWidgets(project, compileProject(dir, target, project, people), {
        "cash-count": [tillsMetrics, balancesMetrics, sharedMetrics],
      })
      expect(dutyChanges(project, project, withWidgetsPolicy, restrictedCompiled, withFourWidgets.pages)).toEqual([
        { role: "cashier", capability: "view treasury.shared", change: "lost" },
      ])

      expect(dutyChanges(project, project, withWidgetsPolicy, baseCompiled, withFourWidgets.pages)).toEqual([
        { role: "cashier", capability: "reveal treasury.closure_seal", change: "lost" },
        { role: "cashier", capability: "view treasury.shared", change: "lost" },
        { role: "supervisor", capability: "view treasury.balances", change: "lost" },
        { role: "supervisor", capability: "view treasury.shared", change: "lost" },
        { role: "supervisor", capability: "view treasury.tills", change: "lost" },
        { role: "treasury.CashAccount.closed_by", capability: "no longer marked treasury.closure_seal", change: "gained" },
      ])
    })
  })

  test("does not claim a single-role grant when a view requires combined roles", () => {
    withCashWorkspace(({ dir, setDomain }) => {
      const project = cashProject()
      const baseCompiled = compileProject(dir, target, project, people)
      const basePolicy = prior(project, baseCompiled)

      setDomain(extraViews)
      const jointCompiled = withWidgets(project, compileProject(dir, target, project, people), {
        "cash-count": [jointBalancesMetrics],
      })
      const jointPolicy = prior(project, jointCompiled)
      const treasury = project.objects[0]!

      expect(jointPolicy.finance(treasury).canReadView("treasury.CashAccount", "treasury.joint_balances", ["cashier"])).toBe(false)
      expect(jointPolicy.finance(treasury).canReadView("treasury.CashAccount", "treasury.joint_balances", ["supervisor"])).toBe(false)
      expect(jointPolicy.finance(treasury).canReadView("treasury.CashAccount", "treasury.joint_balances", ["cashier", "supervisor"])).toBe(true)

      expect(dutyChanges(project, project, basePolicy, jointCompiled, baseCompiled.pages)).toEqual([
        { role: "cashier", capability: "reveal treasury.closure_seal", change: "gained" },
        { role: "treasury.CashAccount.closed_by", capability: "now marked treasury.closure_seal", change: "lost" },
      ])
      expect(dutyChanges(project, project, jointPolicy, baseCompiled, jointCompiled.pages)).toEqual([
        { role: "cashier", capability: "reveal treasury.closure_seal", change: "lost" },
        { role: "treasury.CashAccount.closed_by", capability: "no longer marked treasury.closure_seal", change: "gained" },
      ])
    })
  })

  test("follows assigned surface, duty rebinding, unassigned page, and record object semantics", () => {
    withCashWorkspace(({ dir, setDomain }) => {
      setDomain(extraViews)
      const scoped = cashProject()
      scoped.apps[0]!.surfaces = [surface("supervisor-desk", "supervisor")]
      const compiled = compileProject(dir, target, scoped, people)
      const policy = prior(scoped, compiled)

      const noWidgetPages = compiled.pages
      const surfaceShared = withWidgets(scoped, compiled, {
        "supervisor-desk": [sharedMetrics],
      })
      expect(dutyChanges(scoped, scoped, policy, surfaceShared, noWidgetPages)).toEqual([
        { role: "supervisor", capability: "view treasury.shared", change: "gained" },
      ])

      const duplicatedAcrossPages = withWidgets(scoped, compiled, {
        "cash-count": [sharedMetrics],
        "supervisor-desk": [sharedMetrics],
      })
      expect(dutyChanges(scoped, scoped, policy, duplicatedAcrossPages, surfaceShared.pages)).toEqual([
        { role: "cashier", capability: "view treasury.shared", change: "gained" },
      ])

      const openSurface = structuredClone(scoped)
      openSurface.apps[0]!.surfaces = [surface("supervisor-desk", "")]
      expect(dutyChanges(scoped, openSurface, policy, surfaceShared, surfaceShared.pages)).toEqual([
        { role: "cashier", capability: "view treasury.shared", change: "gained" },
      ])
      expect(dutyChanges(openSurface, scoped, policy, surfaceShared, surfaceShared.pages)).toEqual([
        { role: "cashier", capability: "view treasury.shared", change: "lost" },
      ])

      const splitRoleSurface = withWidgets(scoped, compiled, {
        "supervisor-desk": [cashierOnlyMetrics],
      })
      expect(dutyChanges(scoped, scoped, policy, splitRoleSurface, noWidgetPages)).toEqual([])

      const withoutApp = structuredClone(scoped)
      withoutApp.apps = []
      expect(dutyChanges(scoped, withoutApp, policy, surfaceShared, surfaceShared.pages)).toEqual([
        { role: "supervisor", capability: "view treasury.shared", change: "lost" },
      ])

      const original = cashProject()
      const originalCompiled = withWidgets(original, compileProject(dir, target, original, people), {
        "cash-count": [sharedMetrics, cashierOnlyMetrics],
      })
      const originalPolicy = prior(original, originalCompiled)
      const rebound = cashProject()
      rebound.duties = [
        { id: "duty_teller", label: "Teller" },
        { id: "duty_lead", label: "Lead" },
      ]
      rebound.objects[0]!.bindings = { cashier: "duty_teller", supervisor: "duty_lead" }
      const reboundCompiled = withWidgets(rebound, compileProject(dir, target, rebound, people), {
        "cash-count": [sharedMetrics, cashierOnlyMetrics],
      })
      const viewChanges = dutyChanges(original, rebound, originalPolicy, reboundCompiled, originalCompiled.pages)
        .filter(item => item.capability.startsWith("view "))
      expect(viewChanges).toEqual([
        { role: "cashier", capability: "view treasury.cashier_only", change: "lost" },
        { role: "cashier", capability: "view treasury.shared", change: "lost" },
        { role: "duty_lead", capability: "view treasury.shared", change: "gained" },
        { role: "duty_teller", capability: "view treasury.cashier_only", change: "gained" },
        { role: "duty_teller", capability: "view treasury.shared", change: "gained" },
        { role: "supervisor", capability: "view treasury.shared", change: "lost" },
      ])

      const notes = makeDesign("records", "Notes", "Work", "notes", { label: "Title", review: true, objectKey: "notes" })
      const recordsBefore = projectOf([notes])
      const recordsAfter = structuredClone(recordsBefore)
      recordsAfter.objects[0]!.model.roles[0]!.edit = false
      recordsAfter.objects[0]!.model.roles[1]!.edit = true
      const recordsCompiled = compileProject(dir, target, recordsAfter, people)
      const emptyPolicy = prior(recordsBefore, compileProject(dir, target, recordsBefore, people), installedFinance(recordsBefore, []))
      const recordPages: WorkPage[] = recordsCompiled.pages
      expect(dutyChanges(recordsBefore, recordsAfter, emptyPolicy, recordsCompiled, recordPages)).toEqual([
        { role: "company_notes_editor", capability: "run company_notes.edit", change: "lost" },
        { role: "company_notes_reviewer", capability: "run company_notes.edit", change: "gained" },
      ])
    })
  })

  test("deduplicates canReadView checks across widgets and pages and passes only single roles", () => {
    withCashWorkspace(({ dir, setDomain }) => {
      setDomain(extraViews)
      const project = cashProject()
      project.apps[0]!.surfaces = [surface("supervisor-desk", "supervisor")]
      const compiled = compileProject(dir, target, project, people)
      const basePolicy = financePolicy(project, compiled)
      const calls: string[] = []
      const tracked = (object: Parameters<typeof basePolicy>[0]) => {
        const reader = basePolicy(object)
        return {
          ...reader,
          canReadView(source: string, id: string, assigned: readonly string[]) {
            expect(assigned.length).toBe(1)
            calls.push([source, id, ...assigned].join("|"))
            return reader.canReadView(source, id, assigned)
          },
        }
      }
      const duplicated = withWidgets(project, compiled, {
        "cash-count": [tillsMetrics, tillsChart, sharedMetrics],
        "supervisor-desk": [tillsMetrics, sharedMetrics],
      })
      expect(dutyChanges(project, project, prior(project, compiled, tracked), compiled, duplicated.pages)).toEqual([
        { role: "cashier", capability: "view treasury.shared", change: "lost" },
        { role: "supervisor", capability: "view treasury.shared", change: "lost" },
        { role: "supervisor", capability: "view treasury.tills", change: "lost" },
      ])
      expect(calls.sort()).toEqual([
        "treasury.CashAccount|treasury.shared|cashier",
        "treasury.CashAccount|treasury.shared|supervisor",
        "treasury.CashAccount|treasury.tills|cashier",
        "treasury.CashAccount|treasury.tills|supervisor",
      ])
    })
  })
})
