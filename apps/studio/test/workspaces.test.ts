import { test } from "bun:test"
import { deepStrictEqual, ok, rejects, strictEqual } from "node:assert/strict"
import type { Blueprint } from "../exact/blueprint.ts"
import { caseObject, caseView, projectedFields } from "../exact/review-binding.ts"
import { presentViews } from "../exact/view-present.ts"
import { createWorkspaceTab } from "../exact/workspace-context.ts"
import { accessChanges, accessObjects, cellKey, personAccess, toggleAccess, togglePerson } from "../scripts/studio-access-map.ts"
import { dutyOf, projectOf } from "../scripts/studio-ontology.ts"
import { makeDesign } from "../scripts/studio-project.ts"
import { Arbitrary, between, checkProperty, constantFrom, Effect, literals } from "../../../tools/norn-ts/test/property.ts"

const law = <A>(name: string, inputs: Arbitrary.Arbitrary<A>, holds: (value: A) => void | Promise<void>, runs = 200) =>
  test(name, () => Effect.runPromise(checkProperty(name, inputs, value => Effect.promise(async () => holds(value)), { runs })), 60_000)

const origin = "https://studio.example.test", contextHeader = "x-norn-workspace-context"
const places = ["one", "two", "three"].map(id => ({ id, name: id, deployment: origin, environmentId: "dev", role: "Member", accessMode: "member", hasCell: true, status: "available", context: "v1.private." + id, logo: "" }))
const session = (place: typeof places[number], lies = "") => ({ user: { id: "sam", name: "Sam", email: "sam@example.test" }, organization: { id: place.id, name: place.name, role: "member" }, environmentId: "dev",
  sessionBinding: { revision: "a".repeat(64), authMethod: "password" }, workspaceContext: place.context,
  ...(lies === "context" ? { workspaceContext: "v1.private.other" } : lies === "organization" ? { organization: { id: "other", name: "Other", role: "member" } } : lies === "person" ? { user: { id: "kim", name: "Kim", email: "kim@example.test" } }
    : lies === "environment" ? { environmentId: "live" } : {}) })
const move = Arbitrary.all({ to: between(0, 2), kind: literals(["read", "write", "late", "lie"]), lie: literals(["context", "organization", "person", "environment"]) })

law("a tab only ever shows and writes to the workspace it last confirmed", Arbitrary.array(move, { minLength: 1, maxLength: 6 }), async moves => {
  let lies = "", hold: Promise<void> | undefined, wrote: string[] = []
  const tab = createWorkspaceTab(async (path, init) => {
    const headers = new Headers(init.headers), context = headers.get(contextHeader), place = places.find(item => item.context === context)
    ok(!path.includes("v1.private."))
    if (path.startsWith("/api/workspaces")) return Response.json({ contextVersion: 1, workspaces: places })
    if (path === "/api/me") return Response.json(session(place ?? places[0]!, place ? lies : ""))
    if (init.method === "POST") wrote.push([place?.id, headers.get("x-norn-expected-org"), headers.get("x-norn-expected-env")].join())
    await hold
    return Response.json({ secret: place?.id ?? "none" })
  }, origin)
  const pin = (id: string | null) => JSON.stringify(["sam", id]), keys = (await tab.directory(pin("one"))).items.map(item => item.key)
  let at = "one"
  for (const { to, kind, lie } of moves) {
    const place = places[to]!, before = tab.capture()
    if (kind === "lie") {
      lies = lie
      await rejects(tab.select(pin(at), keys[to]!))
      lies = ""
      await rejects(tab.capture()("/api/host/v1/objects", {}))
      return
    }
    await tab.select(pin(at), keys[to]!)
    at = place.id
    await rejects(before("/api/host/v1/objects", {}))
    const send = tab.capture()
    if (kind === "read") deepStrictEqual(await (await send("/api/host/v1/objects", {})).json(), { secret: at })
    if (kind === "write") {
      wrote = []
      await send("/api/host/v1/actions", { method: "POST" })
      await rejects(send("/api/host/v1/actions", { method: "POST", headers: { "x-norn-expected-org": "other" } }))
      deepStrictEqual(wrote, [[at, at, "dev"].join()])
    }
    if (kind === "late") {
      const release = Promise.withResolvers<void>()
      hold = release.promise
      const late = send("/api/host/v1/objects", {}), other = (to + 1) % 3
      await tab.select(pin(at), keys[other]!)
      at = places[other]!.id
      release.resolve()
      hold = undefined
      await rejects(late)
    }
  }
})

const digestOf = (seed: number) => "sha256:" + seed.toString(16).padStart(64, "0")
const report = (id: string, ref: string, revision: number, seed: number) => ({ id, case_ref: ref, revision, currency: "USD", status: "pending", opened_by: "user:kim", decision_by: "", decision_reason: "", source_receipt_ref: "r-" + id,
  source_evidence_key: "e-" + id, report_schema: "report-v1", receipt_schema: "receipt-v1", report_digest: digestOf(seed), receipt_digest: digestOf(seed + 1), observed_rows: 3, page: 1, line: 1, redacted_source_key: "s-" + id,
  printed_total_minor: 144000, repeated_printed_total_minor: null, line_total_minor: 144000, difference_minor: 0, window_complete: true, repeated_rows: 0, duplicate_signal: false, duplicate_page: null, duplicate_line: null, outstanding_signal_count: 0 })
const damages: Record<string, object> = { none: {}, digest: { report_digest: "f".repeat(64) }, receipt: { receipt_digest: "sha256:" + "A".repeat(64) }, difference: { difference_minor: 999 }, currency: { currency: "usd" }, repeat: { duplicate_signal: true } }
const cases = Arbitrary.array(Arbitrary.array(Arbitrary.map(Arbitrary.all({ sound: between(0, 3), how: constantFrom(Object.keys(damages)) }), made => made.sound ? "none" : made.how), { minLength: 1, maxLength: 3 }), { minLength: 1, maxLength: 4 })

law("one damaged report hides its whole case, says so, and leaves every other case as it was", Arbitrary.all({ cases, scope: literals(["own", "own", "organization", "person"]), twice: literals([false, false, true]) }), async ({ cases, scope, twice }) => {
  let seed = 1
  const made = cases.flatMap((revisions, at) => revisions.map((damage, index) => ({ ref: "case-" + at, revision: index + 1, damage, id: "case-" + at + "-" + (index + 1), seed: (seed += 2) })))
  const rows = [...made, ...(twice ? [{ ...made[0]!, id: "copy" }] : [])].map((item, index) => {
    const values: Record<string, unknown> = { ...report(item.id, item.ref, item.revision, item.seed), ...damages[item.damage] }
    return { id: String(index), fields: Object.entries(projectedFields).map(([name, { schema }]) => ({ id: name, label: name, type: String(schema.kind), source: { kind: "field", field: name },
      value: values[name] === null ? "" : String(values[name]), missing: values[name] === null, markings: "", purposes: "" })) }
  })
  const owner = JSON.stringify({ org: scope === "organization" ? "other" : "org", env: "dev", user: scope === "person" ? "kim" : "sam", role: "member", revision: "1".repeat(64) })
  const shown = presentViews([{ id: caseView, pin: JSON.stringify([owner, "3", "c".repeat(64)]), version: "3", denied: false, choices: [], from: caseObject, snapshot: "12", rows, limit: 100, atLimit: false,
    bound: true, report: true, canSubmit: true, canDecide: false } as never], JSON.stringify(["sam", "org"]))
  if (scope !== "own" || twice) return void await rejects(shown)
  const [page] = await shown, broken = new Set(made.filter(item => item.damage !== "none").map(item => item.ref))
  strictEqual(page!.incomplete, broken.size > 0)
  deepStrictEqual(page!.rows.map(row => [row.reports[0]!.id, row.latest]), made.filter(item => !broken.has(item.ref)).map(item => [item.id, item.revision === cases[Number(item.ref.slice(5))]!.length]))
})

const directory = [{ id: "u1", name: "Rae" }, { id: "u2", name: "Sam" }, { id: "u3", name: "Kim" }]
const requests = makeDesign("records", "Requests", "Operations", "requests"), reviews = makeDesign("records", "Reviews", "Compliance", "reviews")
const start: Blueprint = projectOf([requests, reviews])
start.assignments = [{ user: "u1", duty: dutyOf(requests, "editor") }]
start.groups = [{ key: "team", label: "Team", members: ["u2"], duties: [dutyOf(requests, "reviewer")] }]
const noPolicy = () => { throw Error("No finance app here") }
const grants = (project: Blueprint) => new Set(accessObjects(project, noPolicy).flatMap(object => object.actions.flatMap(action => [...action.holders.keys()].map(duty => [action.id, duty].join()))))
const heldBy = (project: Blueprint) => new Set(directory.flatMap(person => personAccess(project, project, person, noPolicy).objects.flatMap(object => object.actions.filter(action => action.allowed).map(action => person.id + " " + object.label + " " + action.label))))
const cells = accessObjects(start, noPolicy).flatMap(object => object.actions.map(action => ({ source: object.source, key: action.key, id: action.id, read: action.read })))
const edit = Arbitrary.all({ person: literals([false, false, true]), cell: between(0, cells.length - 1), duty: between(0, start.duties.length - 1), user: between(0, 2) })

law("changing one permission changes that permission only, and the summary lists exactly who gains and loses", Arbitrary.array(edit, { minLength: 1, maxLength: 5 }), edits => {
  const project = structuredClone(start)
  for (const { person, cell, duty, user } of edits) {
    const before = grants(project), whole = JSON.stringify(project), role = start.duties[duty]!.id, changed = cells[cell]!
    try {
      if (person) togglePerson(project, directory, directory[user]!.id, role)
      else toggleAccess(project, directory, cellKey(changed.source, changed.key, role))
    } catch {
      strictEqual(JSON.stringify(project), whole)
      continue
    }
    const after = grants(project), moved = [...before, ...after].filter(item => before.has(item) !== after.has(item))
    if (person) deepStrictEqual(moved, [])
    else {
      ok(moved.length > 0)
      const reads = cells.find(item => item.source === changed.source && item.read)!.id
      for (const item of moved) ok(item.startsWith(changed.id + ",") || item === [reads, role].join() || (changed.read && item.endsWith("," + role)), item)
    }
  }
  const was = heldBy(start), now = heldBy(project)
  const summary = accessChanges(start, project, directory, noPolicy, noPolicy)
  const listed = (key: "gains" | "loses") => summary.flatMap(item => item[key].map(found => item.id + " " + found.object + " " + found.action)).sort()
  deepStrictEqual(listed("gains"), [...now].filter(item => !was.has(item)).sort())
  deepStrictEqual(listed("loses"), [...was].filter(item => !now.has(item)).sort())
})
