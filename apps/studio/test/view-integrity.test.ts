import { expect, test } from "bun:test"
import { workspaceScope } from "../exact/dashboard.ts"
import { reportCatalog, schemas } from "./view-fixture.ts"
import { caseObject, caseView } from "../exact/review-binding.ts"
import { presentViews, reportRecord, viewPage, type ViewRow } from "../exact/view-present.ts"
import { digest } from "../exact/work-items.ts"

const org = "org-review"
const env = "dev"
const user = "reviewer-1"
const identity = JSON.stringify([user, org])

type Field = ViewRow["fields"][number]
type Page = Parameters<typeof presentViews>[0][number]

const digestOf = (hex: string) => "sha256:" + hex.repeat(64)

function rawReport(overrides: Record<string, string | number | boolean | null> = {}): Record<string, string | number | boolean | null> {
  const id = String(overrides.id ?? "rec-1")
  const seed = (id.replace(/[^a-f0-9]/g, "") + "a").slice(0, 1)
  return {
    id,
    case_ref: "case-good",
    revision: 1,
    currency: "USD",
    status: "pending",
    opened_by: "user:opener-1",
    decision_by: "",
    decision_reason: "",
    source_receipt_ref: "receipt-" + id,
    source_evidence_key: "evidence-" + id,
    report_schema: "report-v1",
    receipt_schema: "receipt-v1",
    report_digest: digestOf(seed),
    receipt_digest: digestOf(seed === "a" ? "b" : "a"),
    observed_rows: 3,
    page: 1,
    line: 1,
    redacted_source_key: "source-" + id,
    printed_total_minor: 144000,
    repeated_printed_total_minor: null,
    line_total_minor: 144000,
    difference_minor: 0,
    window_complete: true,
    repeated_rows: 0,
    duplicate_signal: false,
    duplicate_page: null,
    duplicate_line: null,
    outstanding_signal_count: 0,
    ...overrides,
  }
}

function makeRow(index: number, values: Record<string, string | number | boolean | null>): ViewRow {
  const fields: Field[] = Object.entries(schemas).map(([name, [spec]]) => {
    const raw = values[name]
    const missing = raw === null
    return {
      id: name,
      label: name,
      type: spec.kind,
      source: { kind: "field", field: name },
      value: missing ? "" : String(raw),
      missing,
      markings: "",
      purposes: "",
    }
  })
  return { id: String(index), fields }
}

function makePin(scopeOverrides: Partial<{ org: string; env: string; user: string; role: string; revision: string }> = {}) {
  const scope = { org, env, user, role: "member", revision: "1".repeat(64), ...scopeOverrides }
  return JSON.stringify([JSON.stringify(scope), "3", "c".repeat(64)])
}

function reviewPage(rows: ViewRow[], overrides: {pin?:string;report?:boolean} = {}): Page {
  return {
    id: caseView,
    pin: makePin(),
    version: "3",
    denied: false,
    choices: [],
    from: caseObject,
    snapshot: "12",
    rows,
    limit: 100,
    atLimit: false,
    bound: true,
    report: true,
    canSubmit: true,
    canDecide: false,
    ...overrides,
  }
}

function genericPage(rows: ViewRow[]): Page {
  return {
    id: "shop.order_totals",
    pin: makePin(),
    version: "3",
    denied: false,
    choices: [],
    from: "shop.Order",
    snapshot: "4",
    rows,
    limit: 20,
    atLimit: false,
  }
}

function reviewCatalog(orgId:string, environmentId:string) {
  const generic = {
    from:"shop.Order", viewId:"shop.order_totals", defaultLimit:20, maxLimit:20,
    select:[{name:"order_no",ty:{kind:"int"}},{name:"amount",ty:{kind:"decimal"}}],
  }
  return reportCatalog({orgId,environmentId},generic)
}

test("isolates malformed stored reports and every sibling revision while retaining unrelated good cases with unchanged row keys", async () => {
  const goodRev2 = makeRow(0, rawReport({ id: "good-2", case_ref: "case-good", revision: 2, report_digest: digestOf("2") }))
  const goodRev1 = makeRow(1, rawReport({
    id: "good-1", case_ref: "case-good", revision: 1, status: "correction_requested",
    decision_by: "user:reviewer-2", decision_reason: "Check line sum", report_digest: digestOf("1"),
  }))
  const blockedPending = makeRow(2, rawReport({
    id: "other-1", case_ref: "case-other", revision: 1, window_complete: false, status: "pending", report_digest: digestOf("3"),
  }))

  const [clean] = await presentViews([reviewPage([goodRev2, goodRev1, blockedPending])], identity)
  expect(clean?.incomplete).toBe(false)
  expect(clean?.rows.map(r => [r.reports[0]?.id, r.latest])).toEqual([
    ["good-2", true],
    ["good-1", false],
    ["other-1", true],
  ])
  expect(clean?.rows[2]?.flagged).toBe(true)
  expect(clean?.rows[2]?.reports[0]?.incomplete).toBe(true)

  const expectedGoodRev2Key = await digest([org, env, caseView, ["good-2", 2, digestOf("2")]])
  const expectedGoodRev1Key = await digest([org, env, caseView, ["good-1", 1, digestOf("1")]])
  const expectedOtherKey = await digest([org, env, caseView, ["other-1", 1, digestOf("3")]])
  expect(clean?.rows.map(r => r.key)).toEqual([expectedGoodRev2Key, expectedGoodRev1Key, expectedOtherKey])

  const badNewerDigest = makeRow(0, rawReport({
    id: "bad-2", case_ref: "case-bad", revision: 2, report_digest: "d".repeat(64),
  }))
  const badOlderValid = makeRow(1, rawReport({
    id: "bad-1", case_ref: "case-bad", revision: 1, report_digest: digestOf("4"),
  }))
  expect(() => reportRecord(badNewerDigest)).toThrow("Inconsistent report summary")

  const [isolatedNewer] = await presentViews([
    reviewPage([badNewerDigest, badOlderValid, makeRow(2, rawReport({ id: "good-2", case_ref: "case-good", revision: 2, report_digest: digestOf("2") })),
      makeRow(3, rawReport({ id: "good-1", case_ref: "case-good", revision: 1, status: "correction_requested", decision_by: "user:reviewer-2", decision_reason: "Check line sum", report_digest: digestOf("1") })),
      makeRow(4, rawReport({ id: "other-1", case_ref: "case-other", revision: 1, window_complete: false, status: "pending", report_digest: digestOf("3") }))]),
  ], identity)
  expect(isolatedNewer?.incomplete).toBe(true)
  expect(isolatedNewer?.rows.map(r => [r.reports[0]?.case_ref, r.reports[0]?.id, r.latest])).toEqual([
    ["case-good", "good-2", true],
    ["case-good", "good-1", false],
    ["case-other", "other-1", true],
  ])
  expect(isolatedNewer?.rows.map(r => r.key)).toEqual([expectedGoodRev2Key, expectedGoodRev1Key, expectedOtherKey])
  expect(isolatedNewer).toMatchObject({ review: true, canSubmit: true, canDecide: false, writable: true })

  const badDecisionOlder = makeRow(0, rawReport({
    id: "bad-dec-1", case_ref: "case-bad-decision", revision: 1, status: "confirmed",
    line_total_minor: 150000, printed_total_minor: 144000, difference_minor: 6000, report_digest: digestOf("5"),
  }))
  const goodSiblingNewer = makeRow(1, rawReport({
    id: "bad-dec-2", case_ref: "case-bad-decision", revision: 2, report_digest: digestOf("6"),
  }))
  expect(() => reportRecord(badDecisionOlder)).toThrow("Inconsistent report decision")

  const [isolatedOlder] = await presentViews([
    reviewPage([goodSiblingNewer, badDecisionOlder, goodRev2]),
  ], identity)
  expect(isolatedOlder?.incomplete).toBe(true)
  expect(isolatedOlder?.rows.map(r => [r.reports[0]?.case_ref, r.reports[0]?.id, r.latest])).toEqual([
    ["case-good", "good-2", true],
  ])
  expect(isolatedOlder?.rows[0]?.key).toBe(expectedGoodRev2Key)

  const [allBad] = await presentViews([reviewPage([badNewerDigest, badOlderValid])], identity)
  expect(allBad?.incomplete).toBe(true)
  expect(allBad?.rows).toEqual([])
})

test("isolates multiple stored-report value defects per validated case_ref without dropping unrelated cases", async () => {
  const good = makeRow(0, rawReport({ id: "ok-1", case_ref: "case-ok", revision: 1, report_digest: digestOf("7") }))
  const defects = [
    rawReport({ id: "d1", case_ref: "case-defect", revision: 2, report_digest: "sha256:" + "A".repeat(64) }),
    rawReport({ id: "d2", case_ref: "case-defect", revision: 2, receipt_digest: "e".repeat(64) }),
    rawReport({ id: "d3", case_ref: "case-defect", revision: 2, difference_minor: 999 }),
    rawReport({ id: "d4", case_ref: "case-defect", revision: 2, currency: "usd" }),
    rawReport({ id: "d5", case_ref: "case-defect", revision: 0 }),
    rawReport({ id: "d6", case_ref: "case-defect", revision: 2, duplicate_signal: true }),
    rawReport({ case_ref: "case-defect", revision: 2, id: "" }),
  ]
  for (const defect of defects) {
    const sibling = makeRow(1, rawReport({ id: "sibling-1", case_ref: "case-defect", revision: 1, report_digest: digestOf("8") }))
    const [page] = await presentViews([reviewPage([makeRow(0, defect), sibling, good])], identity)
    expect(page?.incomplete).toBe(true)
    expect(page?.rows.map(r => r.reports[0]?.case_ref)).toEqual(["case-ok"])
  }
})

test("viewPage returns incomplete on every page type and scopes review row keys by workspace", async () => {
  const makeSend = (scopeOrg: string, scopeEnv: string, role: string, viewRows: unknown[], denied = false) => {
    const me = {
      user: { id: user },
      organization: { id: scopeOrg, role: "member" },
      environmentId: scopeEnv,
      sessionBinding: { revision: "1".repeat(64), authMethod: "password" },
    }
    const defs = reviewCatalog(scopeOrg, scopeEnv)
    const send = async (url: string, init: RequestInit = {}) => {
      if (url === "/api/me") {
        const requested = new Headers(init.headers).get("x-norn-session-duties")?.split(",")
        return Response.json({ ...me, ...(requested ? { memberDuties: requested.includes(role) ? [role] : [] } : {}) })
      }
      if (url.startsWith("/api/host/v1/definitions?")) return Response.json(defs)
      if (url.startsWith("/api/host/v1/views/" + encodeURIComponent(caseView) + "?")) {
        if (denied) return new Response(null, { status: 403 })
        return Response.json({ viewId: caseView, snapshotVersion: 9, limit: 100, rows: viewRows })
      }
      if (url.startsWith("/api/host/v1/views/shop.order_totals?")) {
        return Response.json({ viewId: "shop.order_totals", snapshotVersion: 5, limit: 20, rows: [{ order_no: 1, amount: "12.00" }] })
      }
      throw Error("Unexpected URL: " + url)
    }
    return { send, pin: JSON.stringify(workspaceScope(me)) }
  }

  const goodRow = rawReport({ id: "good-1", case_ref: "case-good", revision: 1, report_digest: digestOf("1") })
  const badRev2 = rawReport({ id: "bad-2", case_ref: "case-bad", revision: 2, report_digest: "f".repeat(64) })
  const badRev1 = rawReport({ id: "bad-1", case_ref: "case-bad", revision: 1, report_digest: digestOf("2") })

  const devClean = makeSend(org, "dev", "report_reconciliation_reviewer", [goodRow])
  const [indexPage] = await viewPage(devClean.send, "", "", devClean.pin)
  expect(indexPage?.incomplete).toBe(false)

  const [generic] = await viewPage(devClean.send, "shop.order_totals", "", devClean.pin)
  expect(generic?.incomplete).toBe(false)
  expect(generic?.review).toBe(false)

  const [deniedPage] = await viewPage(makeSend(org, "dev", "outsider", [goodRow], true).send, caseView, "", devClean.pin)
  expect(deniedPage?.denied).toBe(true)
  expect(deniedPage?.review).toBe(false)
  expect(deniedPage?.incomplete).toBe(false)
  expect(deniedPage?.writable).toBe(false)

  const [cleanReview] = await viewPage(devClean.send, caseView, "", devClean.pin)
  expect(cleanReview).toMatchObject({ review: true, incomplete: false, canSubmit: false, canDecide: true, writable: true })
  expect(cleanReview?.rows).toHaveLength(1)

  const devPartial = makeSend(org, "dev", "report_reconciliation_reviewer", [badRev2, badRev1, goodRow])
  const [partialReview] = await viewPage(devPartial.send, caseView, "", devPartial.pin)
  expect(partialReview).toMatchObject({ review: true, incomplete: true, canSubmit: false, canDecide: true, writable: true })
  expect(partialReview?.rows.map(r => [r.reports[0]?.id, r.latest])).toEqual([["good-1", true]])
  expect(partialReview?.rows[0]?.key).toBe(cleanReview?.rows[0]?.key)

  const readOnly = makeSend(org, "dev", "outsider", [badRev2, badRev1, goodRow])
  const [readOnlyReview] = await viewPage(readOnly.send, caseView, "", readOnly.pin)
  expect(readOnlyReview).toMatchObject({ review: true, incomplete: true, canSubmit: false, canDecide: false, writable: false })
  expect(readOnlyReview?.rows[0]?.key).toBe(cleanReview?.rows[0]?.key)

  const prod = makeSend(org, "prod", "report_reconciliation_reviewer", [badRev2, badRev1, goodRow])
  const [prodReview] = await viewPage(prod.send, caseView, "", prod.pin)
  expect(prodReview?.incomplete).toBe(true)
  expect(prodReview?.rows[0]?.key).not.toBe(cleanReview?.rows[0]?.key)

  const otherOrg = makeSend("org-other", "dev", "report_reconciliation_reviewer", [goodRow])
  const [otherOrgReview] = await viewPage(otherOrg.send, caseView, "", otherOrg.pin)
  expect(otherOrgReview?.rows[0]?.key).not.toBe(cleanReview?.rows[0]?.key)
  expect(otherOrgReview?.rows[0]?.key).not.toBe(prodReview?.rows[0]?.key)
})

test("fails closed when case_ref is unreadable, untrimmed, non-canonical or violates column schema", async () => {
  const good = makeRow(1, rawReport({ id: "good-1", case_ref: "case-good", revision: 1, report_digest: digestOf("1") }))

  for (const badRef of ["", "   ", " case-bad", "case-bad ", "case\nbad", "case\u200bbad", "cafe\u0301", "a".repeat(121)]) {
    const row = makeRow(0, rawReport({ id: "bad-1", case_ref: badRef, report_digest: "x".repeat(64) }))
    await expect(presentViews([reviewPage([row, good])], identity)).rejects.toThrow("Inconsistent report summary")
  }

  const baseBad = makeRow(0, rawReport({ id: "bad-1", case_ref: "case-bad", report_digest: "x".repeat(64) }))
  const schemaFaults: ViewRow[] = [
    { ...baseBad, fields: baseBad.fields.filter(f => f.id !== "case_ref") },
    { ...baseBad, fields: baseBad.fields.map(f => f.id === "case_ref" ? { ...f, missing: true, value: "" } : f) },
    { ...baseBad, fields: baseBad.fields.map(f => f.id === "case_ref" ? { ...f, type: "int" } : f) },
    { ...baseBad, fields: baseBad.fields.map(f => f.id === "case_ref" ? { ...f, source: { kind: "unknown", field: "" } } : f) },
    { ...baseBad, fields: [...baseBad.fields, { ...baseBad.fields.find(f => f.id === "case_ref")!, value: "case-other" }] },
    { ...baseBad, fields: baseBad.fields.filter(f => f.id !== "decision_by") },
    { ...baseBad, fields: baseBad.fields.map(f => f.id === "window_complete" ? { ...f, source: { kind: "field", field: "other" } } : f) },
    { ...baseBad, fields: baseBad.fields.map(f => f.id === "observed_rows" ? { ...f, type: "text" } : f) },
  ]
  for (const broken of schemaFaults) {
    await expect(presentViews([reviewPage([broken, good])], identity)).rejects.toThrow("Unexpected report column")
  }
})

test("fails closed on ambiguous grouping, duplicate revisions, duplicate ids and duplicate view keys", async () => {
  const good1 = makeRow(0, rawReport({ id: "g-1", case_ref: "case-good", revision: 1, report_digest: digestOf("1") }))
  const good1DupRev = makeRow(1, rawReport({ id: "g-2", case_ref: "case-good", revision: 1, report_digest: digestOf("2") }))
  await expect(presentViews([reviewPage([good1, good1DupRev])], identity)).rejects.toThrow("Ambiguous report grouping")

  const badSameRev = makeRow(1, rawReport({ id: "g-bad", case_ref: "case-good", revision: 1, report_digest: "f".repeat(64) }))
  await expect(presentViews([reviewPage([good1, badSameRev])], identity)).rejects.toThrow("Ambiguous report grouping")

  const badSharedIdOtherCase = makeRow(1, rawReport({ id: "g-1", case_ref: "case-bad", revision: 2, report_digest: "f".repeat(64) }))
  await expect(presentViews([reviewPage([good1, badSharedIdOtherCase])], identity)).rejects.toThrow("Ambiguous report grouping")

  const goodSameIdDiffRev = makeRow(1, rawReport({ id: "g-1", case_ref: "case-good", revision: 2, report_digest: digestOf("3") }))
  await expect(presentViews([reviewPage([good1, goodSameIdDiffRev])], identity)).rejects.toThrow("Ambiguous report grouping")

  const badCaseRev2 = makeRow(0, rawReport({ id: "b-2", case_ref: "case-bad", revision: 2, report_digest: "f".repeat(64) }))
  const badCaseRev1a = makeRow(1, rawReport({ id: "b-1", case_ref: "case-bad", revision: 1, report_digest: digestOf("4") }))
  const badCaseRev1b = makeRow(2, rawReport({ id: "b-1", case_ref: "case-bad", revision: 1, report_digest: digestOf("4") }))
  await expect(presentViews([reviewPage([badCaseRev2, badCaseRev1a, badCaseRev1b])], identity)).rejects.toThrow("Ambiguous view selection")
})

test("fails closed on scope mismatches, generic view errors, non-admitted projections and unexpected runtime failures", async () => {
  const badRow = makeRow(0, rawReport({ id: "bad-1", case_ref: "case-bad", revision: 1, report_digest: "f".repeat(64) }))
  await expect(presentViews([reviewPage([badRow], { pin: makePin({ org: "other-org" }) })], identity)).rejects.toThrow("Workspace changed")
  await expect(presentViews([reviewPage([badRow], { pin: makePin({ user: "other-user" }) })], identity)).rejects.toThrow("Workspace changed")
  await expect(presentViews([reviewPage([badRow], { pin: "not-json" })], identity)).rejects.toThrow()
  await expect(presentViews([reviewPage([badRow])], "[]")).rejects.toThrow("Missing view scope")

  const unapprovedReview = reviewPage([badRow], { report: false })
  const [asGeneric] = await presentViews([unapprovedReview], identity)
  expect(asGeneric).toMatchObject({ review: false, incomplete: false, writable: false, canSubmit: false, canDecide: false })
  expect(asGeneric?.rows).toHaveLength(1)

  const genericField: Field = {
    id: "order_no", label: "Order no", type: "int", source: { kind: "field", field: "order_no" },
    value: "1", missing: false, markings: "", purposes: "",
  }
  const dupGeneric = genericPage([{ id: "0", fields: [genericField] }, { id: "0", fields: [genericField] }])
  await expect(presentViews([dupGeneric], identity)).rejects.toThrow("Ambiguous view selection")
  await expect(presentViews([genericPage([null as unknown as ViewRow])], identity)).rejects.toThrow()

  const runtimeFaultRow: ViewRow = {
    id: "0",
    get fields(): Field[] {
      throw TypeError("runtime fault")
    },
  }
  await expect(presentViews([reviewPage([runtimeFaultRow])], identity)).rejects.toThrow("runtime fault")

  const goodRow = makeRow(0, rawReport({ id: "good-1", case_ref: "case-good", revision: 1, report_digest: digestOf("1") }))
  const originalDigest = crypto.subtle.digest
  crypto.subtle.digest = (async () => { throw Error("crypto failure") }) as typeof crypto.subtle.digest
  try {
    await expect(presentViews([reviewPage([goodRow])], identity)).rejects.toThrow("crypto failure")
  } finally {
    crypto.subtle.digest = originalDigest
  }
})
