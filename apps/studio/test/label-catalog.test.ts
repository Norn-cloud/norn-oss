import { beforeEach, expect, test } from "bun:test"
import { mkdtempSync, readFileSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { workspaceScope } from "../exact/dashboard.ts"
import { installedViews } from "../exact/installed-views.ts"
import {
  clearLabelCatalogCache,
  fetchLabelCatalog,
  isValidLocaleTag,
  parseLabelCatalog,
  parsePresentation,
} from "../exact/labels.ts"
import { receivables } from "../exact/receivables.ts"
import { planReceivables } from "../exact/receivables-import.ts"
import { caseObject, caseView, projectedFields } from "../exact/review-binding.ts"
import { viewPage } from "../exact/view-present.ts"
import { loadQueue, prepareStep, submitStep } from "../exact/work-actions.ts"
import { importData } from "../exact/work-import.ts"
import { hideProtected, workSession, type Send } from "../exact/work-session.ts"
import type { WorkPage } from "../exact/work-pages.ts"
import type { Blueprint } from "../exact/blueprint.ts"
import { allowedEndpoints } from "../scripts/studio-permissions.ts"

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
const scopeKeyA = JSON.stringify([scopePin, "3", "a".repeat(64)])
const scopeKeyB = JSON.stringify([scopePin, "3", "b".repeat(64)])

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

test("fetchLabelCatalog validates payloads, isolates scopes, prevents post-clear repopulation, and falls back on non-ok", async () => {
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

  const first = await fetchLabelCatalog(send, "/api/host", query, scopeKeyA, "ar-EG", 3)
  expect(first?.rtl).toBe(true)
  expect(first?.entries["objectType:shop.Order"]?.label).toBe("طلب شراء")
  const second = await fetchLabelCatalog(send, "/api/host", query, scopeKeyA, "ar-EG", 3)
  expect(second).toEqual(first)
  expect(seenHeaders).toEqual([null, '"labels-v3-ar-EG"'])

  const otherReceipt = await fetchLabelCatalog(send, "/api/host", query, scopeKeyB, "ar-EG", 3)
  expect(otherReceipt).toEqual(first)
  expect(seenHeaders).toEqual([null, '"labels-v3-ar-EG"', null])

  hideProtected()
  const afterClear = await fetchLabelCatalog(send, "/api/host", query, scopeKeyA, "ar-EG", 3)
  expect(afterClear).toEqual(first)
  expect(calls).toBe(4)
  expect(seenHeaders).toEqual([null, '"labels-v3-ar-EG"', null, null])

  clearLabelCatalogCache()
  const gate = Promise.withResolvers<Response>()
  const inflight = fetchLabelCatalog(async () => gate.promise, "/api/host", query, scopeKeyA, "ar-EG", 3)
  hideProtected()
  gate.resolve(Response.json(sampleCatalog(), { headers: { etag: '"labels-v3-ar-EG"' } }))
  await inflight
  const seenAfterInflight: Array<string | null> = []
  await fetchLabelCatalog(
    async (_path, init) => {
      seenAfterInflight.push(new Headers(init.headers).get("if-none-match"))
      return Response.json(sampleCatalog(), { headers: { etag: '"labels-v3-ar-EG"' } })
    },
    "/api/host",
    query,
    scopeKeyA,
    "ar-EG",
    3,
  )
  expect(seenAfterInflight).toEqual([null])

  for (const status of [400, 403, 404, 500, 501, 503]) {
    clearLabelCatalogCache()
    const missing = await fetchLabelCatalog(async () => new Response(null, { status }), "/api/host", query, scopeKeyA, "en", 3)
    expect(missing).toBeUndefined()
  }
  clearLabelCatalogCache()
  const networkFailed = await fetchLabelCatalog(async () => { throw TypeError("offline") }, "/api/host", query, scopeKeyA, "en", 3)
  expect(networkFailed).toBeUndefined()
  clearLabelCatalogCache()
  const brokenStream = new Response(new ReadableStream({
    start(controller) { controller.error(new TypeError("stream disconnected")) },
  }))
  expect(await fetchLabelCatalog(async () => brokenStream, "/api/host", query, scopeKeyA, "en", 3)).toBeUndefined()

  clearLabelCatalogCache()
  expect(
    await fetchLabelCatalog(async () => Response.json(sampleCatalog({ definitionsVersion: 4 })), "/api/host", query, scopeKeyA, "ar-EG", 3),
  ).toBeUndefined()
  clearLabelCatalogCache()
  expect(
    await fetchLabelCatalog(async () => new Response("not-json"), "/api/host", query, scopeKeyA, "ar-EG", 3),
  ).toBeUndefined()
  clearLabelCatalogCache()
  expect(
    await fetchLabelCatalog(
      async () => Response.json(sampleCatalog({ entries: { "objectType:shop.Order": { label: "bad\nlabel", review: "reviewed" } } })),
      "/api/host",
      query,
      scopeKeyA,
      "ar-EG",
      3,
    ),
  ).toBeUndefined()

  expect(isValidLocaleTag("x-custom")).toBe(true)
  expect(isValidLocaleTag("i-default")).toBe(true)
  expect(isValidLocaleTag("zh-Hant-TW")).toBe(true)
  expect(isValidLocaleTag("en-US-u-ca-gregory")).toBe(true)
  for (const invalidTag of ["en_US!", "en-a", "en-x", "en-12", "en-u-ca-u-nu", " en ", "\u212aa"]) {
    expect(isValidLocaleTag(invalidTag)).toBe(false)
  }
  expect(parseLabelCatalog(sampleCatalog({ locale: "x-custom", direction: "ltr", rtl: false })).locale).toBe("x-custom")
  const hundredEmoji = "😀".repeat(100)
  expect(hundredEmoji.length).toBe(200)
  expect(parsePresentation({ title: hundredEmoji })?.title).toBe(hundredEmoji)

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

test("viewPage keeps sibling views distinct, maps object presentation by source field, preserves technical checks, and protects report columns", async () => {
  const view = {
    viewId: "shop.order_totals",
    from: "shop.Order",
    defaultLimit: 10,
    maxLimit: 20,
    presentation: {
      title: "مراجعة الطلبات",
      description: "ملخص الطلبات المعتمدة",
      titleProperty: "order_ref",
      summaryColumns: ["total_amt", "state"],
      fields: {
        order_ref: { label: "مرجع الطلب" },
        currency: { hidden: true },
        token_hash: { label: "بصمة التحقق" },
        internal_note: { technical: true },
        state: {
          values: {
            settled: { label: "تمت التسوية", tone: "positive" },
          },
        },
      },
    },
    select: [
      { name: "order_ref", ty: { kind: "text" }, value: { kind: "field", path: { property: "order_ref" } } },
      { name: "currency", ty: { kind: "currency" }, value: { kind: "field", path: { property: "currency" } } },
      {
        name: "total_amt",
        ty: { kind: "decimal", currencySource: { property: "currency" } },
        value: { kind: "field", path: { property: "amount" } },
      },
      { name: "state", ty: { kind: "enum", values: ["open", "settled"] }, value: { kind: "field", path: { property: "state" } } },
      { name: "token_hash", ty: { kind: "text" }, value: { kind: "field", path: { property: "token_hash" } } },
      { name: "internal_note", ty: { kind: "text" }, value: { kind: "field", path: { property: "internal_note" } } },
    ],
  }
  const siblingA = {
    viewId: "shop.late_orders",
    from: "shop.Order",
    defaultLimit: 10,
    maxLimit: 20,
    select: [{ name: "order_ref", ty: { kind: "text" }, value: { kind: "field", path: { property: "order_ref" } } }],
  }
  const siblingB = {
    viewId: "shop.open_orders",
    from: "shop.Order",
    defaultLimit: 10,
    maxLimit: 20,
    select: [{ name: "order_ref", ty: { kind: "text" }, value: { kind: "field", path: { property: "order_ref" } } }],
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
          extensions: {
            "norn.v2/1.0.0": {
              object: {
                name: "shop.Order",
                presentation: {
                  title: "Object Title Should Not Override Views",
                  fields: {
                    amount: { label: "قيمة الطلب" },
                  },
                },
              },
              views: [view, siblingA, siblingB],
            },
          },
        },
      },
    ],
  }
  const rowsDoc = {
    viewId: "shop.order_totals",
    snapshotVersion: 9,
    limit: 10,
    rows: [
      {
        order_ref: "ORD-77",
        currency: "USD",
        total_amt: "450.00",
        state: "settled",
        token_hash: "sha256:" + "a".repeat(64),
        internal_note: "batch-9",
      },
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
  expect(index?.choices.map(c => [c.id, c.title])).toEqual([
    ["shop.late_orders", "Late orders"],
    ["shop.open_orders", "Open orders"],
    ["shop.order_totals", "مراجعة الطلبات"],
  ])
  expect(index?.choices.find(c => c.id === "shop.order_totals")?.subtitle).toBe("ملخص الطلبات المعتمدة")
  expect(index?.choices.find(c => c.id === "shop.late_orders")?.subtitle).toBe("Shop · طلب شراء")

  const [page] = await viewPage(send, "shop.order_totals", index!.pin, scopePin, "ar-EG")
  expect(labelCalls).toBe(2)
  expect(notModifiedHits).toBe(1)
  expect(page?.heading).toBe("مراجعة الطلبات")
  expect(page?.type).toBe("طلب شراء")
  const presented = page!.rows[0]!
  expect(presented.heading).toBe("ORD-77")
  expect(presented.subtitle).toBe("مرجع الطلب")
  expect(presented.tone).toBe("emerald")
  expect(presented.fields.map(f => f.id)).toEqual(["order_ref", "total_amt", "state", "token_hash", "internal_note"])
  expect(presented.fields.find(f => f.id === "token_hash")).toMatchObject({ label: "بصمة التحقق", technical: true })
  expect(presented.fields.find(f => f.id === "internal_note")?.technical).toBe(true)
  expect(presented.fields.find(f => f.id === "total_amt")).toMatchObject({ label: "قيمة الطلب", display: "450.00 USD" })
  expect(presented.fields.find(f => f.id === "state")).toMatchObject({ label: "الحالة", display: "تمت التسوية" })
  expect(presented.metrics).toEqual([
    { id: "total_amt", label: "قيمة الطلب", value: "450.00 USD", tone: "neutral" },
    { id: "state", label: "الحالة", value: "تمت التسوية", tone: "emerald" },
  ])

  const withoutOverride = { ...view, presentation: undefined }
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
  expect(fromCatalogOnly?.rows[0]?.fields.find(f => f.id === "total_amt")?.label).toBe("المبلغ")

  const reportView = {
    viewId: caseView,
    from: caseObject,
    access: "report_reconciliation.access",
    defaultLimit: 100,
    maxLimit: 100,
    orderBy: [
      { column: "case_ref", direction: "asc" },
      { column: "revision", direction: "desc" },
    ],
    presentation: { fields: { report_schema: { hidden: true } } },
    select: Object.entries(projectedFields).map(([field, spec]) => ({
      name: field,
      ty: spec.nullable ? { kind: "option", inner: spec.schema } : spec.schema,
      value: { kind: "field", path: { property: field } },
    })),
  }
  const reportDefs = {
    version: 3,
    receiptSha256: "a".repeat(64),
    admitted: true,
    artifacts: [
      {
        kind: "entity",
        lifecycle: "active",
        scope: { orgId: "acme", environmentId: "dev" },
        payload: {
          objectType: { name: caseObject },
          extensions: { "norn.v2/1.0.0": { object: { name: caseObject }, views: [reportView] } },
        },
      },
    ],
  }
  const reportRow = {
    id: "case-1",
    case_ref: "CASE-1",
    revision: 1,
    report_digest: "sha256:" + "1".repeat(64),
    receipt_digest: "sha256:" + "2".repeat(64),
    currency: "USD",
    status: "pending",
    printed_total_minor: 1000,
    line_total_minor: 1000,
    difference_minor: 0,
    repeated_printed_total_minor: null,
    repeated_rows: 0,
    outstanding_signal_count: 0,
    page: 1,
    line: 1,
    duplicate_page: null,
    duplicate_line: null,
    observed_rows: 1,
    window_complete: true,
    duplicate_signal: false,
    opened_by: "user:alice",
    decision_by: "",
    decision_reason: "",
    source_receipt_ref: "rcpt-1",
    source_evidence_key: "ev-1",
    redacted_source_key: "src-1",
    report_schema: "v1",
    receipt_schema: "v1",
  }
  const [reportPage] = await viewPage(
    async path => {
      if (path === "/api/me") return Response.json(me)
      if (path.startsWith("/api/host/v1/definitions")) return Response.json(reportDefs)
      if (path.startsWith("/api/host/v1/views/" + encodeURIComponent(caseView))) {
        return Response.json({ viewId: caseView, snapshotVersion: 1, limit: 100, rows: [reportRow] })
      }
      throw Error("Unexpected path: " + path)
    },
    caseView,
    "",
    scopePin,
  )
  expect(reportPage?.review).toBe(true)
  expect(reportPage?.rows).toHaveLength(1)
  expect(reportPage?.rows[0]?.heading).toBe("CASE-1")
})

test("work-actions, work-import, and managed permissions authorize and localize refusals from /v1/labels", async () => {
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
  let activeMe = workMe
  let expireDuringLabels = false
  const send: Send = async (path, init) => {
    if (path === "/api/me") return Response.json(activeMe)
    if (path.startsWith("/api/host/v1/labels")) {
      if (expireDuringLabels) activeMe = { ...workMe, sessionPin: "rotated" }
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

  expireDuringLabels = true
  const rotated = await prepareStep(send, [receivables], "receivables", pin, "ORD-001", "request_evidence", "", queue.stamp)
  expect(rotated.status).toBe("stale")
  expireDuringLabels = false
  activeMe = workMe

  const csv = "record,order,customer,account,currency,amount,reference,source,version,booked,observed\norder,ORD-999,Northwind,Operating,USD,100.00,,,,,\n"
  const importAdapter = { ...receivables, planImport: planReceivables }
  const imported = await importData(send, [importAdapter], "receivables", pin, csv, false, "")
  expect(imported.rows[0]?.status).toBe("Held")
  expect(imported.rows[0]?.reason).toBe("الحساب مغلق. افتح مراجعة جديدة.")

  const managedProject = {
    company: "Acme",
    timezone: "UTC",
    people: [],
    groups: [],
    duties: [],
    objects: [
      {
        source: "requests",
        kind: "records",
        history: false,
        bindings: { requester: "requester" },
        model: {
          roles: [{ key: "requester", label: "Requester" }],
          initial: "open",
          fields: [{ key: "title", label: "Title", kind: "text", required: true }],
          rules: [],
          steps: [],
        },
      },
    ],
    apps: [],
  } as unknown as Blueprint
  const allowForMember = allowedEndpoints(managedProject, ["requester"], () => ({
    grants: {},
    canReadView: () => false,
  }))
  const allowForStranger = allowedEndpoints(managedProject, ["unrelated"], () => ({
    grants: {},
    canReadView: () => false,
  }))
  expect(allowForMember("/v1/labels")).toBe(true)
  expect(allowForStranger("/v1/labels")).toBe(false)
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
