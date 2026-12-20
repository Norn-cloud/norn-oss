import { describe, expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { resolve } from "node:path"
import { receivables } from "../exact/receivables.ts"
import { pageTitleBytes, validatePage, validateViewLayout, validateViewPage } from "../exact/work-pages.ts"
import { workSession } from "../exact/work-session.ts"
import type { WorkContext } from "../exact/work-items.ts"

const digest = "a".repeat(64)
const validWidget = { kind: "metrics" as const, view: "receivables.summary", columns: ["total"] }
const validBinding = {
  action: "receivables.open_receivable",
  scope: "setup" as const,
  after: "queue" as const,
  ids: ["receivable"],
  roles: ["collector"],
  inputs: [],
}

describe("combined integration regression guards", () => {
  test("receivables retains imported action origins and empty/populated totals", async () => {
    expect(receivables.origins?.imports).toEqual([
      "open_receivable",
      "record_report",
      "record_credit",
      "correct_credit",
    ])
    const emptyContext: WorkContext = {
      actor: "user:sam",
      roles: ["collector"],
      practice: false,
      read: async () => [],
    }
    const empty = await receivables.load(emptyContext)
    expect(empty.metrics.map(m => m.value)).toEqual(["—", "—", "—"])

    const populatedContext: WorkContext = {
      ...emptyContext,
      read: async type => type === "receivables.Receivable" ? [{
        id: "ord-1",
        version: 1,
        state: "open",
        values: {
          order_ref: "ORD-1",
          customer: "Northwind",
          account_ref: "ACC-1",
          currency: "USD",
          amount_minor: 50000,
          received_minor: 12500,
          reported_minor: 0,
          report_reference: "",
          report_code: "",
          selection: 0,
        },
      }] : [],
    }
    const populated = await receivables.load(populatedContext)
    expect(populated.metrics.map(m => [m.id, m.value])).toEqual([
      ["ordered", "$500.00"],
      ["received", "$125.00"],
      ["outstanding", "$375.00"],
    ])
  })

  test("work-pages shares validateIdentity across work and view pages with UTF-8 byte title limits", () => {
    const longAscii = "A".repeat(120)
    const arabicWithinLimit = "تقرير ".repeat(20).trim()
    const arabicOverByteLimit = "أ".repeat(129)
    expect(new TextEncoder().encode(arabicWithinLimit).length).toBeLessThanOrEqual(pageTitleBytes)
    expect(arabicOverByteLimit.length).toBeLessThan(pageTitleBytes)
    expect(new TextEncoder().encode(arabicOverByteLimit).length).toBeGreaterThan(pageTitleBytes)

    const baseWork = {
      id: "receivables",
      title: arabicWithinLimit,
      accent: "indigo" as const,
      source: "receivables.Receivable",
      definition: digest,
      size: 12,
      widgets: [validWidget],
      bindings: [validBinding],
    }
    expect(validatePage(baseWork, receivables).title).toBe(arabicWithinLimit)
    expect(validatePage({ ...baseWork, title: longAscii }, receivables).title).toBe(longAscii)
    expect(() => validatePage({ ...baseWork, title: arabicOverByteLimit }, receivables)).toThrow(/Invalid app page/)
    expect(() => validatePage({ ...baseWork, widgets: [{ ...validWidget, view: "other.summary" }] }, receivables)).toThrow(/Widget outside/)

    const baseView = {
      id: "receivables-report",
      title: arabicWithinLimit,
      accent: "emerald" as const,
      source: "receivables.Receivable",
      widgets: [validWidget],
    }
    const owner = { id: "receivables-report", namespace: "receivables" }
    expect(validateViewLayout(baseView, owner).title).toBe(arabicWithinLimit)
    expect(validateViewPage({ ...baseView, definition: digest }, owner).title).toBe(arabicWithinLimit)
    expect(() => validateViewPage({ ...baseView, title: arabicOverByteLimit, definition: digest }, owner)).toThrow(/Invalid app page/)
    expect(() => validateViewPage({ ...baseView, definition: digest, widgets: [{ ...validWidget, view: "foreign.summary" }] }, owner)).toThrow(/Widget outside/)
  })

  test("workSession admits combined operationPages and #702 viewPages with UTF-8 titles", () => {
    const title = "لوحة متابعة التحصيلات والمطابقات اليومية المعتمدة لعمليات الخزينة"
    const session = workSession({
      user: { id: "sam" },
      organization: { id: "org-1" },
      environmentId: "prod",
      principal: "user:sam",
      roles: ["collector"],
      practice: false,
      revision: "1",
      sessionPin: "pin-1",
      operationPages: [{
        id: "receivables",
        title,
        accent: "indigo",
        source: "receivables.Receivable",
        definition: digest,
        size: 12,
        widgets: [validWidget],
        bindings: [validBinding],
      }],
      viewPages: [{
        id: "receivables-report",
        title,
        accent: "emerald",
        source: "receivables.Receivable",
        definition: digest,
        widgets: [validWidget],
      }],
    }, [receivables])
    expect(session.pages.map(p => p.id)).toEqual(["receivables"])
    expect(session.viewPages.map(p => p.id)).toEqual(["receivables-report"])
    expect(session.viewPagesUnavailable).toBe(false)
  })

  test("exact-studio.sh stages view-widgets.ts and all seven combined UI files", () => {
    const script = readFileSync(resolve(import.meta.dir, "../scripts/exact-studio.sh"), "utf8")
    const stageLine = script.split("\n").find(line => line.includes("registry.contract") && line.includes("-- \"$@\""))
    expect(stageLine).toBeDefined()
    for (const file of [
      "view-widgets.ts",
      "workspace-context.ts",
      "object-governance.contract",
      "object-governance.ts",
      "provenance-weave.contract",
      "provenance-weave.ts",
      "pipeline-showcase.contract",
      "pipeline-showcase.ts",
    ]) {
      expect(stageLine).toContain(file)
    }
    const packCopy = script.split("\n").find(line => line.includes("cp app.contract") && line.includes("\"$generation/source/\""))
    expect(packCopy).toBeDefined()
    for (const contract of ["object-governance.contract", "provenance-weave.contract", "pipeline-showcase.contract"]) {
      expect(packCopy).toContain(contract)
    }
    expect(script).toContain("./src/v2/index.d.ts")
    const clientTsconfig = JSON.parse(readFileSync(resolve(import.meta.dir, "../tsconfig.client.json"), "utf8")) as { include: string[] }
    expect(clientTsconfig.include).toContain("node_modules/@norn/authoring/src/v2/define.ts")
    expect(clientTsconfig.include).toContain("node_modules/@norn/authoring/src/v2/view.ts")
  })
})
