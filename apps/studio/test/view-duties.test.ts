import { expect, test } from "bun:test"
import { workspace, workspaceScope } from "../exact/dashboard.ts"
import { reportCatalog } from "./view-fixture.ts"
import { installedViews } from "../exact/installed-views.ts"
import { caseObject, caseView, reportDuties, reviewPermissions } from "../exact/review-binding.ts"
import { memberDuties } from "../exact/studio-schema.ts"
import { viewPage } from "../exact/view-present.ts"

const org = "org a/1"
const env = "stage/1"
const user = "opener-1"
const rev1 = "1".repeat(64)
const rev2 = "2".repeat(64)
const baseMe = {
  user: { id: user },
  organization: { id: org, role: "member" },
  environmentId: env,
}
const boundMe = (revision = rev1, duties?: unknown) => ({
  ...baseMe,
  sessionBinding: { revision, authMethod: "password" },
  ...(duties !== undefined ? { memberDuties: duties } : {}),
})
const pinFor = (profile: unknown) => JSON.stringify(workspaceScope(profile))
const query = "?orgId=" + encodeURIComponent(org) + "&environmentId=" + encodeURIComponent(env)
const defsPath = "/api/host/v1/definitions" + query
const casePath = "/api/host/v1/views/" + encodeURIComponent(caseView) + query + "&limit=100"
const genericView = {
  viewId: "shop.order_totals",
  from: "shop.Order",
  defaultLimit: 1,
  maxLimit: 20,
  select: [{ name: "order_no", ty: { kind: "int" } }],
}
const genericPath = "/api/host/v1/views/" + encodeURIComponent(genericView.viewId) + query + "&limit=1"

const caseRow = {
  id: "case-1",
  case_ref: "RPT-1",
  revision: 1,
  currency: "USD",
  status: "pending",
  opened_by: "user:" + user,
  decision_by: "",
  decision_reason: "",
  source_receipt_ref: "rcpt-1",
  source_evidence_key: "ev-1",
  report_schema: "report-v1",
  receipt_schema: "receipt-v1",
  report_digest: "sha256:" + "a".repeat(64),
  receipt_digest: "sha256:" + "b".repeat(64),
  observed_rows: 3,
  page: 1,
  line: 1,
  redacted_source_key: "src-1",
  printed_total_minor: 10000,
  repeated_printed_total_minor: null,
  line_total_minor: 10000,
  difference_minor: 0,
  window_complete: true,
  repeated_rows: 0,
  duplicate_signal: false,
  duplicate_page: null,
  duplicate_line: null,
  outstanding_signal_count: 0,
}
const caseAnswer = { viewId: caseView, snapshotVersion: 7, rows: [caseRow], limit: 100 }
const genericAnswer = { viewId: genericView.viewId, snapshotVersion: 2, rows: [{ order_no: 1 }], limit: 1 }

function reviewCatalog(options: { withBinding?: boolean; scope?: { orgId: string; environmentId: string } } = {}) {
  const scope = options.scope ?? { orgId: org, environmentId: env }
  return reportCatalog(scope,genericView,options.withBinding)
}

function recordSession(...replies: unknown[]) {
  const calls: Array<{ path: string; headers: Record<string, string> }> = []
  const send = async (path: string, init: RequestInit) => {
    expect(init.credentials).toBe("same-origin")
    expect(init.cache).toBe("no-store")
    expect(init.redirect).toBe("error")
    const headers = Object.fromEntries(new Headers(init.headers).entries())
    calls.push({ path, headers })
    const reply = replies.shift()
    if (reply === undefined) throw Error("Unexpected request: " + path)
    return reply instanceof Response ? reply : Response.json(reply)
  }
  return { send, calls }
}

test("absent opt-in or missing session binding produces no writable duties", async () => {
  expect(memberDuties({ memberDuties: reportDuties }, [])).toEqual([])
  expect(memberDuties({ memberDuties: "malformed" }, [])).toEqual([])
  expect(memberDuties({}, reportDuties)).toEqual([])
  expect(memberDuties(null, reportDuties)).toEqual([])
  expect(memberDuties("profile", reportDuties)).toEqual([])
  expect(reviewPermissions([])).toEqual({ canSubmit: false, canDecide: false })

  const pin = pinFor(boundMe())
  const unsolicited = recordSession(boundMe(rev1, reportDuties), boundMe(rev1, reportDuties))
  const noOptIn = await workspace(unsolicited.send, pin)
  expect(noOptIn.duties).toEqual([])
  await noOptIn.confirm()
  expect(unsolicited.calls).toEqual([
    { path: "/api/me", headers: { "x-norn-session-projection": "1" } },
    { path: "/api/me", headers: { "x-norn-session-projection": "1" } },
  ])

  const unbound = { ...baseMe, memberDuties: reportDuties }
  const unboundPin = pinFor(baseMe)
  const noBinding = recordSession(unbound, unbound)
  const withoutRevision = await workspace(noBinding.send, unboundPin, reportDuties)
  expect(withoutRevision.duties).toEqual([])
  await withoutRevision.confirm()
  expect(noBinding.calls).toEqual([
    { path: "/api/me", headers: { "x-norn-session-projection": "1", "x-norn-session-duties": reportDuties.join(",") } },
    { path: "/api/me", headers: { "x-norn-session-projection": "1", "x-norn-session-duties": reportDuties.join(",") } },
  ])

  const omittedSession = recordSession(boundMe(), boundMe())
  const omitted = await workspace(omittedSession.send, pin, reportDuties)
  expect(omitted.duties).toEqual([])
  await omitted.confirm()

  const catalog = reviewCatalog()
  const readOnly = recordSession(boundMe(), catalog, caseAnswer, catalog, boundMe())
  const [withoutDuties] = await viewPage(readOnly.send, caseView, "", pin)
  expect(withoutDuties).toMatchObject({ review: true, canSubmit: false, canDecide: false, writable: false })

  const unboundView = recordSession(unbound, catalog, caseAnswer, catalog, unbound)
  const [withoutBinding] = await viewPage(unboundView.send, caseView, "", unboundPin)
  expect(withoutBinding).toMatchObject({ review: true, canSubmit: false, canDecide: false, writable: false })

  const unboundCatalog = reviewCatalog({ withBinding: false })
  const missingContract = recordSession(boundMe(rev1, reportDuties), unboundCatalog, caseAnswer, unboundCatalog, boundMe(rev1, reportDuties))
  const [withoutContract] = await viewPage(missingContract.send, caseView, "", pin)
  expect(withoutContract).toMatchObject({ review: true, canSubmit: false, canDecide: false, writable: false })

  const indexSession = recordSession(boundMe(rev1, reportDuties), catalog, boundMe(rev1, reportDuties))
  const [indexPage] = await viewPage(indexSession.send, "", "", pin)
  expect(indexPage).toMatchObject({ review: false, canSubmit: false, canDecide: false, writable: false })
  expect(indexSession.calls).toEqual([
    { path: "/api/me", headers: { "x-norn-session-projection": "1" } },
    { path: defsPath, headers: {} },
    { path: "/api/me", headers: { "x-norn-session-projection": "1" } },
  ])

  const genericSession = recordSession(boundMe(rev1, reportDuties), catalog, genericAnswer, catalog, boundMe(rev1, reportDuties))
  const [genericPage] = await viewPage(genericSession.send, genericView.viewId, "", pin)
  expect(genericPage).toMatchObject({ review: false, canSubmit: false, canDecide: false, writable: false })
  expect(genericSession.calls).toEqual([
    { path: "/api/me", headers: { "x-norn-session-projection": "1" } },
    { path: defsPath, headers: {} },
    { path: genericPath, headers: {} },
    { path: defsPath, headers: {} },
    { path: "/api/me", headers: { "x-norn-session-projection": "1" } },
  ])
})

test("subset opt-in headers request exact duties and project only matching grants", async () => {
  const pin = pinFor(boundMe())
  const openerOnly = ["report_reconciliation_opener"] as const

  const subset = recordSession(boundMe(rev1, [...openerOnly]), boundMe(rev1, [...openerOnly]))
  const scoped = await workspace(subset.send, pin, openerOnly)
  expect(scoped.duties).toEqual(["report_reconciliation_opener"])
  await scoped.confirm()
  expect(subset.calls).toEqual([
    { path: "/api/me", headers: { "x-norn-session-projection": "1", "x-norn-session-duties": "report_reconciliation_opener" } },
    { path: "/api/me", headers: { "x-norn-session-projection": "1", "x-norn-session-duties": "report_reconciliation_opener" } },
  ])

  const emptySubset = recordSession(boundMe(rev1, []), boundMe(rev1, []))
  expect((await workspace(emptySubset.send, pin, openerOnly)).duties).toEqual([])

  for (const outside of [["report_reconciliation_reviewer"], ["report_reconciliation_opener", "report_reconciliation_reviewer"]]) {
    const rejected = recordSession(boundMe(rev1, outside))
    await expect(workspace(rejected.send, pin, openerOnly)).rejects.toThrow("Unexpected membership duties")
    expect(rejected.calls).toEqual([
      { path: "/api/me", headers: { "x-norn-session-projection": "1", "x-norn-session-duties": "report_reconciliation_opener" } },
    ])
  }

  expect(memberDuties({ memberDuties: ["report_reconciliation_reviewer", "report_reconciliation_opener"] }, reportDuties))
    .toEqual(["report_reconciliation_opener", "report_reconciliation_reviewer"])

  const catalog = reviewCatalog()
  const cases: ReadonlyArray<readonly [string[], { canSubmit: boolean; canDecide: boolean; writable: boolean }]> = [
    [[], { canSubmit: false, canDecide: false, writable: false }],
    [["report_reconciliation_opener"], { canSubmit: true, canDecide: false, writable: true }],
    [["report_reconciliation_reviewer"], { canSubmit: false, canDecide: true, writable: true }],
    [["report_reconciliation_reviewer", "report_reconciliation_opener"], { canSubmit: true, canDecide: true, writable: true }],
  ]
  for (const [duties, expected] of cases) {
    expect(reviewPermissions(duties)).toEqual({ canSubmit: expected.canSubmit, canDecide: expected.canDecide })
    const me = boundMe(rev1, duties)
    const s = recordSession(me, catalog, caseAnswer, catalog, me)
    const [page] = await viewPage(s.send, caseView, "", pin)
    expect(page).toMatchObject({ id: caseView, denied: false, review: true, ...expected })
    expect(page?.rows[0]?.reports[0]).toMatchObject({ id: "case-1", own: true, decidedHere: false })
    expect(s.calls).toEqual([
      { path: "/api/me", headers: { "x-norn-session-projection": "1", "x-norn-session-duties": reportDuties.join(",") } },
      { path: defsPath, headers: {} },
      { path: casePath, headers: {} },
      { path: defsPath, headers: {} },
      { path: "/api/me", headers: { "x-norn-session-projection": "1", "x-norn-session-duties": reportDuties.join(",") } },
    ])
  }
})

test("unrelated, duplicate and malformed memberDuties fail closed before or after view reads", async () => {
  const pin = pinFor(boundMe())
  const catalog = reviewCatalog()

  for (const unexpected of [
    ["other_duty"],
    ["report_reconciliation_opener", "other_duty"],
    [""],
    ["report_reconciliation_opener", "report_reconciliation_opener"],
  ]) {
    expect(() => memberDuties({ memberDuties: unexpected }, reportDuties)).toThrow("Unexpected membership duties")
    const before = recordSession(boundMe(rev1, unexpected))
    await expect(viewPage(before.send, caseView, "", pin)).rejects.toThrow("Unexpected membership duties")
    expect(before.calls.map(c => c.path)).toEqual(["/api/me"])
    const during = recordSession(boundMe(rev1, ["report_reconciliation_opener"]), catalog, caseAnswer, catalog, boundMe(rev1, unexpected))
    await expect(viewPage(during.send, caseView, "", pin)).rejects.toThrow("Unexpected membership duties")
    expect(during.calls.map(c => c.path)).toEqual(["/api/me", defsPath, casePath, defsPath, "/api/me"])
  }

  const tooMany = Array.from({ length: 65 }, (_, index) => "duty_" + index)
  expect(() => memberDuties({ memberDuties: tooMany }, tooMany)).toThrow()
  expect(() => memberDuties({ memberDuties: undefined }, reportDuties)).toThrow()

  for (const malformed of [null, "report_reconciliation_opener", [123], [null], { opener: true }, tooMany]) {
    expect(() => memberDuties({ memberDuties: malformed }, reportDuties)).toThrow()
    const before = recordSession(boundMe(rev1, malformed))
    await expect(viewPage(before.send, caseView, "", pin)).rejects.toThrow()
    expect(before.calls.map(c => c.path)).toEqual(["/api/me"])
    const during = recordSession(boundMe(rev1, ["report_reconciliation_opener"]), catalog, caseAnswer, catalog, boundMe(rev1, malformed))
    await expect(viewPage(during.send, caseView, "", pin)).rejects.toThrow()
    expect(during.calls.map(c => c.path)).toEqual(["/api/me", defsPath, casePath, defsPath, "/api/me"])
  }
})

test("same-user duty changes during a read fail closed with and without revision changes", async () => {
  const pin = pinFor(boundMe())
  const catalog = reviewCatalog()

  const sameRevisionDrift: ReadonlyArray<readonly [unknown, unknown]> = [
    [boundMe(rev1, ["report_reconciliation_opener", "report_reconciliation_reviewer"]), boundMe(rev1, ["report_reconciliation_opener"])],
    [boundMe(rev1, ["report_reconciliation_opener"]), boundMe(rev1, [])],
    [boundMe(rev1, ["report_reconciliation_opener"]), boundMe(rev1)],
    [boundMe(rev1, ["report_reconciliation_opener"]), boundMe(rev1, ["report_reconciliation_reviewer"])],
    [boundMe(rev1, []), boundMe(rev1, ["report_reconciliation_opener"])],
    [boundMe(rev1), boundMe(rev1, ["report_reconciliation_opener"])],
  ]
  for (const [first, second] of sameRevisionDrift) {
    const wsSession = recordSession(first, second)
    const ws = await workspace(wsSession.send, pin, reportDuties)
    await expect(ws.confirm()).rejects.toThrow("Workspace changed")

    const pageSession = recordSession(first, catalog, caseAnswer, catalog, second)
    await expect(viewPage(pageSession.send, caseView, "", pin)).rejects.toThrow("Workspace changed")
    expect(pageSession.calls.map(c => c.path)).toEqual(["/api/me", defsPath, casePath, defsPath, "/api/me"])
  }

  const reorderedFirst = boundMe(rev1, ["report_reconciliation_reviewer", "report_reconciliation_opener"])
  const reorderedSecond = boundMe(rev1, ["report_reconciliation_opener", "report_reconciliation_reviewer"])
  const wsOrder = recordSession(reorderedFirst, reorderedSecond)
  const wsStable = await workspace(wsOrder.send, pin, reportDuties)
  expect(wsStable.duties).toEqual(["report_reconciliation_opener", "report_reconciliation_reviewer"])
  await wsStable.confirm()
  const pageOrder = recordSession(reorderedFirst, catalog, caseAnswer, catalog, reorderedSecond)
  const [stablePage] = await viewPage(pageOrder.send, caseView, "", pin)
  expect(stablePage).toMatchObject({ review: true, canSubmit: true, canDecide: true, writable: true })

  const revisionDrift: ReadonlyArray<readonly [unknown, unknown]> = [
    [boundMe(rev1, ["report_reconciliation_opener"]), boundMe(rev2, [])],
    [boundMe(rev1, ["report_reconciliation_opener"]), boundMe(rev2, ["report_reconciliation_opener"])],
    [boundMe(rev1, ["report_reconciliation_opener"]), { ...baseMe, memberDuties: ["report_reconciliation_opener"] }],
  ]
  for (const [first, second] of revisionDrift) {
    const wsSession = recordSession(first, second)
    const ws = await workspace(wsSession.send, pin, reportDuties)
    await expect(ws.confirm()).rejects.toThrow("Workspace changed")

    const pageSession = recordSession(first, catalog, caseAnswer, catalog, second)
    await expect(viewPage(pageSession.send, caseView, "", pin)).rejects.toThrow("Workspace changed")
    expect(pageSession.calls.map(c => c.path)).toEqual(["/api/me", defsPath, casePath, defsPath, "/api/me"])
  }
})

test("duty-aware review reads preserve org, env and user scope and fail closed on scoped denial", async () => {
  const me = boundMe(rev1, reportDuties)
  const pin = pinFor(me)
  const catalog = reviewCatalog()

  const wsSession = recordSession(me, me)
  const ws = await workspace(wsSession.send, pin, reportDuties)
  expect(ws.active).toEqual({ org, env, user, role: "member", revision: rev1 })
  expect(ws.query).toBe(query.slice(1))
  expect(ws.pin).toBe(pin)
  expect(JSON.parse(ws.pin)).toEqual({ org, env, user, role: "member", revision: rev1 })
  await ws.confirm()

  for (const drifted of [
    { ...me, organization: { ...me.organization, id: "other-org" } },
    { ...me, environmentId: "prod" },
    { ...me, user: { id: "other-user" } },
    { ...me, organization: { ...me.organization, role: "viewer" } },
  ]) {
    const before = recordSession(drifted)
    await expect(viewPage(before.send, caseView, "", pin)).rejects.toThrow("Workspace changed")
    expect(before.calls.map(c => c.path)).toEqual(["/api/me"])

    const during = recordSession(me, catalog, caseAnswer, catalog, drifted)
    await expect(viewPage(during.send, caseView, "", pin)).rejects.toThrow("Workspace changed")
    expect(during.calls.map(c => c.path)).toEqual(["/api/me", defsPath, casePath, defsPath, "/api/me"])
  }

  const wrongIdentity = recordSession(me)
  await expect(installedViews(wrongIdentity.send, caseView, "", JSON.stringify(["other-user", org]), pin))
    .rejects.toThrow("Session changed")
  expect(wrongIdentity.calls.map(c => c.path)).toEqual(["/api/me"])

  for (const foreignScope of [{ orgId: "other-org", environmentId: env }, { orgId: org, environmentId: "prod" }]) {
    const foreign = recordSession(me, reviewCatalog({ scope: foreignScope }))
    await expect(viewPage(foreign.send, caseView, "", pin)).rejects.toThrow()
    expect(foreign.calls.map(c => c.path)).toEqual(["/api/me", defsPath])
  }

  const forbidden = () => Response.json({ ...caseAnswer, reason: "forbidden" }, { status: 403 })
  const rawDeniedSession = recordSession(me, catalog, forbidden(), catalog, me)
  const [rawDenied] = await installedViews(rawDeniedSession.send, caseView, "", JSON.stringify([user, org]), pin)
  expect(rawDenied).toEqual({
    id: caseView,
    pin: JSON.stringify([pin, "3", "c".repeat(64)]),
    version: "3",
    denied: true,
    choices: [],
    from: caseObject,
    title: "Case status",
    widgets: [],
    snapshot: "",
    rows: [],
    key: [], limit: 0,
    atLimit: false,
    report: true,
    canSubmit: false,
    canDecide: false,
  })
  expect("bound" in rawDenied!).toBe(false)

  const deniedSession = recordSession(me, catalog, forbidden(), catalog, me)
  const [deniedPage] = await viewPage(deniedSession.send, caseView, "", pin)
  expect(deniedPage).toEqual({
    id: caseView,
    pin: JSON.stringify([pin, "3", "c".repeat(64)]),
    version: "3",
    denied: true,
    from: caseObject,
    snapshot: "",
    key: [], limit: 0,
    atLimit: false,
    incomplete: false,
    choices: [],
    domains: [],
    surfaces: [],
    heading: "Report reconciliation",
    type: "Reconciliation Case",
    review: false,
    rows: [],
    canSubmit: false,
    canDecide: false,
    writable: false,
  })
  expect(deniedSession.calls).toEqual([
    { path: "/api/me", headers: { "x-norn-session-projection": "1", "x-norn-session-duties": reportDuties.join(",") } },
    { path: defsPath, headers: {} },
    { path: casePath, headers: {} },
    { path: defsPath, headers: {} },
    { path: "/api/me", headers: { "x-norn-session-projection": "1", "x-norn-session-duties": reportDuties.join(",") } },
  ])

  for (const afterDenial of [
    boundMe(rev1, ["report_reconciliation_opener"]),
    boundMe(rev2, reportDuties),
    { ...me, organization: { ...me.organization, id: "other-org" } },
    { ...me, environmentId: "prod" },
    { ...me, user: { id: "other-user" } },
  ]) {
    const driftDuringDenial = recordSession(me, catalog, forbidden(), catalog, afterDenial)
    await expect(viewPage(driftDuringDenial.send, caseView, "", pin)).rejects.toThrow("Workspace changed")
    expect(driftDuringDenial.calls.map(c => c.path)).toEqual(["/api/me", defsPath, casePath, defsPath, "/api/me"])
  }

  const deniedMe = recordSession(forbidden())
  await expect(viewPage(deniedMe.send, caseView, "", pin)).rejects.toThrow("Dashboard unavailable")
  expect(deniedMe.calls.map(c => c.path)).toEqual(["/api/me"])

  const deniedDefs = recordSession(me, forbidden())
  await expect(viewPage(deniedDefs.send, caseView, "", pin)).rejects.toThrow("Dashboard unavailable")
  expect(deniedDefs.calls.map(c => c.path)).toEqual(["/api/me", defsPath])
})
