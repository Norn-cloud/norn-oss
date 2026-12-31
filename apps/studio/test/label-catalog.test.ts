import { beforeEach, expect, test } from "bun:test"
import { mkdtempSync, readFileSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { workspaceScope } from "../exact/dashboard.ts"
import { installedViews } from "../exact/installed-views.ts"
import {
  clearLabelCatalogCache,
  fetchLabelCatalog,
  parseLabelCatalog,
} from "../exact/labels.ts"
import { receivables } from "../exact/receivables.ts"
import { planReceivables } from "../exact/receivables-import.ts"
import { viewPage } from "../exact/view-present.ts"
import { loadQueue, prepareStep, submitStep } from "../exact/work-actions.ts"
import { importData } from "../exact/work-import.ts"
import { hideProtected, workSession, type Send } from "../exact/work-session.ts"
import type { WorkPage } from "../exact/work-pages.ts"

beforeEach(() => {
  clearLabelCatalogCache()
})

const me = {
  user: { id: "reader" },
  organization: { id: "acme", role: "member" },
  environmentId: "dev",
  sessionBinding: { revision: "1".repeat(64), authMethod: "password" },
}
const scopePin = JSON.stringify(workspaceScope(me))
const query = "orgId=acme&environmentId=dev"

function sampleCatalog(overrides: Record<string, unknown> = {}) {
  return {
    definitionsVersion: 3,
    locale: "ar-EG",
    direction: "rtl",
    rtl: true,
    etag: '"labels-v3-ar-EG"',
    entries: {
      "objectType:shop.Order": { label: "طلب شراء", review: "reviewed", aliases: [], plural: {} },
      "property:shop.Order.amount": { label: "المبلغ", review: "reviewed", aliases: [], plural: {} },
      "property:shop.Order.state": { label: "الحالة", review: "reviewed", aliases: [], plural: {} },
      "enumValue:shop.Order.state=settled": { label: "مسوى", review: "reviewed", aliases: [], plural: {} },
      "refusal:receivables.closed": {
        label: "الحساب مغلق.",
        description: "افتح مراجعة جديدة.",
        review: "reviewed",
        aliases: [],
        plural: {},
      },
      "refusal:authz.denied": {
        label: "لا تملك صلاحية تنفيذ هذه الخطوة.",
        review: "reviewed",
        aliases: [],
        plural: {},
      },
    },
    uiStrings: {
      "studio.ui/m0000000000000001": { label: "حفظ", review: "reviewed", aliases: [], plural: {} },
    },
    glossary: [{ term: "VAT", kind: "do_not_translate", translation: "VAT", caseSensitive: true }],
    requiredLocales: ["en", "ar-EG"],
    ...overrides,
  }
}

test("fetchLabelCatalog validates payloads, reuses ETag 304 responses, and clears on hideProtected", async () => {
  const seenHeaders: Array<string | null> = []
  let calls = 0
  const send: Send = async (path, init) => {
    calls++
    expect(path).toBe(`/api/host/v1/labels?${query}&locale=ar-EG&version=3`)
    const inm = new Headers(init.headers).get("if-none-match")
    seenHeaders.push(inm)
    if (inm === '"labels-v3-ar-EG"') return new Response(null, { status: 304, headers: { etag: '"labels-v3-ar-EG"' } })
    return Response.json(sampleCatalog(), { headers: { etag: '"labels-v3-ar-EG"' } })
  }

  const first = await fetchLabelCatalog(send, "/api/host", query, "ar-EG", 3)
  expect(first?.rtl).toBe(true)
  expect(first?.entries["objectType:shop.Order"]?.label).toBe("طلب شراء")
  const second = await fetchLabelCatalog(send, "/api/host", query, "ar-EG", 3)
  expect(second).toEqual(first)
  expect(seenHeaders).toEqual([null, '"labels-v3-ar-EG"'])

  hideProtected()
  const third = await fetchLabelCatalog(send, "/api/host", query, "ar-EG", 3)
  expect(third).toEqual(first)
  expect(calls).toBe(3)
  expect(seenHeaders).toEqual([null, '"labels-v3-ar-EG"', null])

  for (const status of [403, 404, 501]) {
    clearLabelCatalogCache()
    const missing = await fetchLabelCatalog(async () => new Response(null, { status }), "/api/host", query, "en", 3)
    expect(missing).toBeUndefined()
  }
  clearLabelCatalogCache()
  await expect(fetchLabelCatalog(async () => Response.json(sampleCatalog({ definitionsVersion: 4 })), "/api/host", query, "ar-EG", 3))
    .rejects.toThrow("Label catalog version mismatch")
  clearLabelCatalogCache()
  await expect(fetchLabelCatalog(async () => new Response(null, { status: 500 }), "/api/host", query, "ar-EG", 3))
    .rejects.toThrow("Label catalog unavailable")

  for (const bad of [
    null,
    sampleCatalog({ definitionsVersion: -1 }),
    sampleCatalog({ locale: "en_US!" }),
    sampleCatalog({ direction: "ltr", rtl: true }),
    sampleCatalog({ etag: "" }),
    sampleCatalog({ entries: { "objectType:shop.Order": { label: "ok\u202e", review: "reviewed" } } }),
    sampleCatalog({ entries: { "objectType:shop.Order": { label: "ok", review: "draft" } } }),
  ]) {
    expect(() => parseLabelCatalog(bad)).toThrow()
  }
})

test("viewPage consumes /v1/labels and authored presentation metadata for titles, columns, enums, visibility, and tones", async () => {
  const view = {
    viewId: "shop.order_totals",
    from: "shop.Order",
    defaultLimit: 10,
    maxLimit: 20,
    presentation: {
      title: "مراجعة الطلبات",
      description: "ملخص الطلبات المعتمدة",
      titleProperty: "order_key",
      summaryColumns: ["amount", "state"],
      fields: {
        order_key: { label: "مرجع الطلب", technical: false },
        currency: { hidden: true },
        internal_note: { technical: true },
        state: {
          values: {
            settled: { label: "تمت التسوية", tone: "positive" },
          },
        },
      },
    },
    select: [
      { name: "order_key", ty: { kind: "text" }, value: { kind: "field", path: { property: "order_key" } } },
      { name: "currency", ty: { kind: "currency" }, value: { kind: "field", path: { property: "currency" } } },
      {
        name: "amount",
        ty: { kind: "decimal", currencySource: { property: "currency" } },
        value: { kind: "field", path: { property: "amount" } },
      },
      { name: "state", ty: { kind: "enum", values: ["open", "settled"] }, value: { kind: "field", path: { property: "state" } } },
      { name: "internal_note", ty: { kind: "text" }, value: { kind: "field", path: { property: "internal_note" } } },
    ],
  }
  const defsDoc = {
    version: 3,
    receiptSha256: "a".repeat(64),
    admitted: true,
    artifacts: [
      {
        kind: "labels",
        lifecycle: "active",
        scope: { orgId: "acme", environmentId: "dev" },
        payload: { labelsVersion: "0.1", entries: [] },
      },
      {
        kind: "entity",
        lifecycle: "active",
        scope: { orgId: "acme", environmentId: "dev" },
        payload: {
          objectType: { name: "shop.Order" },
          extensions: { "norn.v2/1.0.0": { object: { name: "shop.Order" }, views: [view] } },
        },
      },
    ],
  }
  const rowsDoc = {
    viewId: "shop.order_totals",
    snapshotVersion: 9,
    limit: 10,
    rows: [
      { order_key: "ORD-77", currency: "USD", amount: "450.00", state: "settled", internal_note: "batch-9" },
    ],
  }

  let labelCalls = 0
  let notModifiedHits = 0
  const send: Send = async (path, init) => {
    if (path === "/api/me") return Response.json(me)
    if (path.startsWith("/api/host/v1/definitions")) return Response.json(defsDoc)
    if (path.startsWith("/api/host/v1/labels")) {
      labelCalls++
      if (new Headers(init.headers).get("if-none-match") === '"labels-v3-ar-EG"') {
        notModifiedHits++
        return new Response(null, { status: 304, headers: { etag: '"labels-v3-ar-EG"' } })
      }
      return Response.json(sampleCatalog(), { headers: { etag: '"labels-v3-ar-EG"' } })
    }
    if (path.startsWith("/api/host/v1/views/shop.order_totals")) return Response.json(rowsDoc)
    throw Error("Unexpected path: " + path)
  }

  const [index] = await viewPage(send, "", "", scopePin, "ar-EG")
  expect(index?.choices).toHaveLength(1)
  expect(index?.choices[0]).toMatchObject({
    id: "shop.order_totals",
    title: "مراجعة الطلبات",
    subtitle: "ملخص الطلبات المعتمدة",
  })

  const [page] = await viewPage(send, "shop.order_totals", index!.pin, scopePin, "ar-EG")
  expect(labelCalls).toBe(2)
  expect(notModifiedHits).toBe(1)
  expect(page?.heading).toBe("مراجعة الطلبات")
  expect(page?.type).toBe("طلب شراء")
  const presented = page!.rows[0]!
  expect(presented.heading).toBe("ORD-77")
  expect(presented.subtitle).toBe("مرجع الطلب")
  expect(presented.tone).toBe("emerald")
  expect(presented.fields.map(f => f.id)).toEqual(["order_key", "amount", "state", "internal_note"])
  expect(presented.fields.find(f => f.id === "order_key")?.technical).toBe(false)
  expect(presented.fields.find(f => f.id === "internal_note")?.technical).toBe(true)
  expect(presented.fields.find(f => f.id === "amount")).toMatchObject({ label: "المبلغ", display: "450.00 USD" })
  expect(presented.fields.find(f => f.id === "state")).toMatchObject({ label: "الحالة", display: "تمت التسوية" })
  expect(presented.metrics).toEqual([
    { id: "amount", label: "المبلغ", value: "450.00 USD", tone: "neutral" },
    { id: "state", label: "الحالة", value: "تمت التسوية", tone: "emerald" },
  ])

  const withoutOverride = {
    ...view,
    presentation: undefined,
  }
  const defsCatalogOnly = {
    ...defsDoc,
    artifacts: [
      defsDoc.artifacts[0],
      {
        ...defsDoc.artifacts[1],
        payload: {
          objectType: { name: "shop.Order" },
          extensions: { "norn.v2/1.0.0": { object: { name: "shop.Order" }, views: [withoutOverride] } },
        },
      },
    ],
  }
  const [fromCatalogOnly] = await installedViews(
    async (path, init) => {
      if (path.startsWith("/api/host/v1/definitions")) return Response.json(defsCatalogOnly)
      return send(path, init)
    },
    "shop.order_totals",
    "",
    JSON.stringify([me.user.id, me.organization.id]),
    scopePin,
    "ar-EG",
  )
  expect(fromCatalogOnly?.rows[0]?.fields.find(f => f.id === "state")?.display).toBe("مسوى")
})

test("work-actions and work-import localize refusals from /v1/labels before English fallbacks", async () => {
  const workPage: WorkPage = {
    id: "receivables",
    title: "Receivables",
    size: 12,
    source: "receivables.Receivable",
    definition: "a".repeat(64),
    accent: "indigo",
    bindings: [
      {
        action: "receivables.request_evidence",
        scope: "record",
        after: "record",
        roles: ["collector"],
        ids: ["receivable", "request"],
        inputs: [
          { name: "request_code", kind: "text" },
          { name: "reason", kind: "text" },
        ],
      },
      {
        action: "receivables.open_receivable",
        scope: "import",
        after: "queue",
        roles: ["collector"],
        ids: ["receivable"],
        inputs: [
          { name: "order_ref", kind: "text" },
          { name: "customer", kind: "text" },
          { name: "account_ref", kind: "text" },
          { name: "currency", kind: "text" },
          { name: "amount_minor", kind: "int" },
        ],
      },
    ],
  }
  const workMe = {
    operations: true,
    principal: "user:sam",
    clock: { date: "2026-03-01", timezone: "UTC", asOf: "2026-03-01T10:00:00.000Z" },
    organization: { id: "office" },
    user: { id: "sam" },
    roles: ["collector"],
    environmentId: "local",
    revision: "1",
    sessionPin: "current",
    practice: false,
    operationPages: [workPage],
  }
  const { pin } = workSession(workMe, [receivables])
  const row = {
    objectType: "receivables.Receivable",
    scope: "office/local",
    id: "ORD-001",
    version: 1,
    withheld: false,
    withheldProperties: [] as string[],
    values: {
      order_ref: "ORD-001",
      currency: "USD",
      customer: "Northwind",
      account_ref: "Bank",
      amount_minor: 10000,
      reported_minor: 3000,
      report_reference: "Deposit",
      received_minor: 0,
      status: "open",
    },
  }
  let refusalCode = "receivables.closed"
  const send: Send = async (path, init) => {
    if (path === "/api/me") return Response.json(workMe)
    if (path.startsWith("/api/host/v1/labels")) {
      if (new Headers(init.headers).get("if-none-match") === '"labels-v3-ar-EG"') {
        return new Response(null, { status: 304, headers: { etag: '"labels-v3-ar-EG"' } })
      }
      return Response.json(sampleCatalog(), { headers: { etag: '"labels-v3-ar-EG"' } })
    }
    if (path.startsWith("/api/host/v1/objects/receivables.Receivable")) {
      return Response.json({
        objectType: "receivables.Receivable",
        records: [row],
        quarantineCount: 0,
        next: null,
        total: { count: 1, approximate: false },
      })
    }
    if (path.startsWith("/api/host/v1/objects/")) {
      const type = new URL(path, "http://127.0.0.1").pathname.split("/").at(-1)
      return Response.json({ objectType: type, records: [], quarantineCount: 0, next: null, total: { count: 0, approximate: false } })
    }
    if (path.includes("/v2/actions/") && path.includes("/preflight")) {
      return Response.json(
        { format: "norn/refusal@2", code: refusalCode, category: "precondition", message: "English fallback", explanation: "" },
        { status: refusalCode.startsWith("authz.") ? 403 : 422 },
      )
    }
    if (path.includes("/v2/actions/")) {
      return Response.json(
        { format: "norn/refusal@2", code: refusalCode, category: "precondition", message: "English fallback", explanation: "" },
        { status: 422 },
      )
    }
    throw Error("Unexpected path: " + path)
  }

  const queue = await loadQueue(send, [receivables], "receivables", pin, "ORD-001", "", 0, "attention")
  const prepared = await prepareStep(send, [receivables], "receivables", pin, "ORD-001", "request_evidence", "", queue.stamp)
  expect(prepared).toMatchObject({ status: "refused", message: "الحساب مغلق. افتح مراجعة جديدة." })

  refusalCode = "authz.denied"
  const denied = await prepareStep(send, [receivables], "receivables", pin, "ORD-001", "request_evidence", "", queue.stamp)
  expect(denied).toMatchObject({ status: "denied", message: "لا تملك صلاحية تنفيذ هذه الخطوة." })

  refusalCode = "receivables.closed"
  const allowPreflightSend: Send = async (path, init) => {
    if (path.includes("/preflight")) return Response.json({ ok: true })
    return send(path, init)
  }
  const ready = await prepareStep(allowPreflightSend, [receivables], "receivables", pin, "ORD-001", "request_evidence", "", queue.stamp)
  expect(ready.status).toBe("ready")
  const submitted = await submitStep(allowPreflightSend, [receivables], "receivables", pin, "ORD-001", "request_evidence", "", ready.proof)
  expect(submitted).toMatchObject({ status: "refused", message: "الحساب مغلق. افتح مراجعة جديدة." })

  const csv = "record,order,customer,account,currency,amount,reference,source,version,booked,observed\norder,ORD-999,Northwind,Operating,USD,100.00,,,,,\n"
  const importAdapter = { ...receivables, planImport: planReceivables }
  const imported = await importData(send, [importAdapter], "receivables", pin, csv, false, "")
  expect(imported.rows[0]?.status).toBe("Held")
  expect(imported.rows[0]?.reason).toBe("الحساب مغلق. افتح مراجعة جديدة.")
})

test("exact-strings compiles the tracked studio-lexicon.ts directly without temporary lexicon files", () => {
  const stageDir = mkdtempSync(join(tmpdir(), "norn-studio-strings-"))
  try {
    const script = resolve(import.meta.dir, "../scripts/exact-strings.ts")
    const run = Bun.spawnSync(["bun", script, stageDir], { stdout: "pipe", stderr: "pipe" })
    expect(run.exitCode).toBe(0)
    const en = JSON.parse(readFileSync(join(stageDir, "strings/en.json"), "utf8")) as Record<string, string>
    const ar = JSON.parse(readFileSync(join(stageDir, "strings/ar.json"), "utf8")) as Record<string, string>
    expect(Object.keys(en).length).toBeGreaterThan(900)
    expect(Object.keys(ar).length).toBe(Object.keys(en).length)
    expect(ar["Installed views"]).toBe("العروض المثبّتة")
  } finally {
    rmSync(stageDir, { recursive: true, force: true })
  }
})
