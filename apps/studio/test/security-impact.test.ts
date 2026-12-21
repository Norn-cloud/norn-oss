import { expect, test } from "bun:test"
import { securityDomain } from "../exact/security-model.ts"
import type { Blueprint } from "../exact/studio-schema.ts"
import { securityImpact } from "../scripts/security-impact.ts"
import { projectOf } from "../scripts/studio-ontology.ts"
import { makeDesign } from "../scripts/studio-project.ts"

const people = [{ id: "kim", name: "Kim" }, { id: "sam", name: "Sam" }]
const ns = "company_requests"

function base() {
  const project = projectOf([makeDesign("records", "Requests", "Work", "requests", { label: "Title", review: true, objectKey: "requests" })],
    [{ user: "sam", duty: ns + "_reviewer" }, { user: "kim", duty: ns + "_editor" }])
  return project
}
const clone = (project: Blueprint): Blueprint => structuredClone(project)
const auditors = (reveal: { role: string; marking: string }[] = []) => ({ kind: "policy", id: "auditors",
  spec: { label: "Auditors", readers: [], grants: [{ role: "duty_auditor", action: ns + ".approve" }], reveal, declassify: [] } })
const marking = { kind: "marking", id: "secret", spec: { label: "Secret", severity: "high", mask: { kind: "redacted" },
  fields: [{ object: "Record", field: "name" }], confidentialOutcomes: [] } }
const makerChecker = { kind: "separation", id: "four_eyes", owner: ns + ".approve", spec: { rule: "makerChecker", requesterField: "created_by" } }
function withAuditor(project: Blueprint, ...declarations: object[]) {
  project.duties.push({ id: "duty_auditor", label: "Auditor" })
  project.assignments.push({ user: "kim", duty: "duty_auditor" })
  securityDomain(project, ns).declarations.push(...declarations as never[])
  return project
}

test("no change reports nothing", () => {
  const live = withAuditor(base(), auditors(), marking, makerChecker)
  expect(securityImpact(live, clone(live), people)).toEqual({ lines: [], widening: [], narrowing: [] })
})

test("a new role, grant and assignment widens access", () => {
  const live = base()
  const draft = withAuditor(clone(live), auditors())
  const impact = securityImpact(live, draft, people)
  expect(impact.widening).toContain("Gain · Kim · can approve Requests (Auditor)")
  expect(impact.narrowing).toEqual([])
  expect(impact.lines).toEqual(impact.widening)
})

test("revoking a grant narrows access", () => {
  const live = withAuditor(base(), auditors())
  const draft = clone(live)
  const policy = draft.domains![0]!.declarations[0]!.spec as { grants: unknown[]; readers: string[] }
  policy.grants = []
  policy.readers = ["duty_auditor"]
  const impact = securityImpact(live, draft, people)
  expect(impact.narrowing).toEqual(["Lose · Role Auditor · can approve Requests (Auditor)", "Lose · Kim · can approve Requests (Auditor)"])
  expect(impact.widening).toEqual([])
})

test("a loosened condition widens and a stricter one narrows", () => {
  const live = withAuditor(base(), { ...auditors(), spec: { ...auditors().spec,
    grants: [{ role: "duty_auditor", action: ns + ".approve", when: [{ field: "name", equals: "Small" }] }] } })
  const draft = withAuditor(base(), auditors())
  const loosened = securityImpact(live, draft, people)
  expect(loosened.widening).toEqual([
    "Gain · Role Auditor · can read requests (Auditor)",
    "Loosen · Role Auditor · can approve Requests (Auditor) · was only when Title is Small, now always",
    "Gain · Kim · can read requests (Auditor)",
    "Loosen · Kim · can approve Requests (Auditor) · was only when Title is Small, now always",
  ])
  expect(securityImpact(draft, live, people).narrowing).toEqual([
    "Lose · Role Auditor · can read requests (Auditor)",
    "Tighten · Role Auditor · can approve Requests (Auditor) · was always, now only when Title is Small",
    "Lose · Kim · can read requests (Auditor)",
    "Tighten · Kim · can approve Requests (Auditor) · was always, now only when Title is Small",
  ])
})

test("a new marking masks the field for readers without reveal", () => {
  const live = withAuditor(base(), auditors())
  const draft = clone(live)
  securityDomain(draft, ns).declarations.push(marking as never)
  const impact = securityImpact(live, draft, people)
  expect(impact.widening).toEqual([])
  expect(impact.narrowing).toEqual([
    "Title on Requests becomes masked for Editor",
    "Title on Requests becomes masked for Reviewer",
    "Title on Requests becomes masked for Auditor",
  ])
})

test("a reveal grant unmasks the field and is widening", () => {
  const live = withAuditor(base(), auditors(), marking)
  const draft = clone(live)
  securityDomain(draft, ns).declarations[0] = auditors([{ role: "duty_auditor", marking: "secret" }]) as never
  const impact = securityImpact(live, draft, people)
  expect(impact.widening).toEqual(["Gain · Role Auditor · can see Secret unmasked (Auditor)", "Gain · Kim · can see Secret unmasked (Auditor)", "Title on Requests becomes visible to Auditor"])
  expect(impact.narrowing).toEqual([])
})

test("removing maker-checker separation widens and adding it narrows", () => {
  const live = withAuditor(base(), auditors(), makerChecker)
  const draft = withAuditor(base(), auditors())
  const removed = securityImpact(live, draft, people)
  expect(removed.widening).toContain("Remove separation · Approve must be done by someone other than the person in Created by.")
  expect(removed.narrowing).toEqual([])
  const added = securityImpact(draft, live, people)
  expect(added.narrowing).toEqual(["Add separation · Approve must be done by someone other than the person in Created by."])
  expect(added.widening).toEqual([])
})

test("labels are sanitised and long impacts are capped", () => {
  const live = base()
  const draft = withAuditor(clone(live), auditors())
  draft.duties.find(duty => duty.id === "duty_auditor")!.label = "Aud\u202eitor\n"
  const many = Array.from({ length: 120 }, (_, index) => ({ id: "p" + String(index).padStart(3, "0"), name: "P" + index }))
  for (const person of many) draft.assignments.push({ user: person.id, duty: "duty_auditor" })
  const impact = securityImpact(live, draft, [...people, ...many])
  expect(impact.widening).toContain("Gain · Kim · can approve Requests (Auditor)")
  expect(impact.lines).toHaveLength(100)
  expect(impact.lines.at(-1)).toBe(impact.widening.length - 99 + " more changes")
})

const text = { kind: "text", maxBytes: 120 } as const
function typed(access: string, marked = true) {
  const project = projectOf([])
  project.duties.push({ id: "duty_clerk", label: "Clerk" }, { id: "duty_auditor", label: "Auditor" })
  project.domains = [{ namespace: "inventory", version: "1.0.0", scope: ["org", "environment"], access, objects: [{ name: "Parcel", fields: [
    { name: "code", type: text }, { name: "serial", type: text, ...(marked ? { marking: "inventory.serial" } : {}) }], links: [], implements: [], unique: [], ownedRows: [] }],
    interfaces: [], settings: [], declarations: [
      { kind: "action", id: "approve", spec: { bindings: [{ name: "parcel", mode: "pin", object: "Parcel" }] } },
      { kind: "policy", id: "strict", spec: { label: "Strict", readers: ["duty_auditor"], grants: [], reveal: [], declassify: [] } },
      { kind: "policy", id: "open", spec: { label: "Open", readers: ["duty_clerk"], grants: [], reveal: [], declassify: [] } },
    ] }]
  return project
}

test("a grant to a role nobody holds yet widens access", () => {
  const live = base()
  live.duties.push({ id: "duty_auditor", label: "Auditor" })
  const draft = clone(live)
  securityDomain(draft, ns).declarations.push(auditors() as never)
  expect(securityImpact(live, draft, people).widening).toContain("Gain · Role Auditor · can approve Requests (Auditor)")
})

test("switching the domain to a wider access policy widens access", () => {
  const impact = securityImpact(typed("inventory.strict"), typed("inventory.open"), people)
  expect(impact.widening).toContain("Gain · Role Clerk · can approve Inventory as a member of inventory.open (Clerk)")
  expect(impact.narrowing).toContain("Lose · Role Auditor · can approve Inventory as a member of inventory.strict (Auditor)")
})

test("removing a native field marking widens access", () => {
  expect(securityImpact(typed("inventory.strict"), typed("inventory.strict", false), people).widening)
    .toEqual(["serial on Inventory becomes visible to Auditor", "serial on Inventory becomes visible to Clerk"])
})

test("a share grant for a role that cannot read widens access", () => {
  const live = withAuditor(base(), marking)
  const draft = clone(live)
  securityDomain(draft, ns).declarations.push({ kind: "policy", id: "sharers", spec: { label: "Sharers", readers: [], grants: [], reveal: [], declassify: [{ role: "duty_auditor", marking: "secret" }] } } as never)
  expect(securityImpact(live, draft, people).widening).toContain("Title on Requests becomes shareable by Auditor")
})

test("dropping a confidential outcome widens access", () => {
  const confidential = { ...marking, spec: { ...marking.spec, confidentialOutcomes: [ns + ".approve"] } }
  const impact = securityImpact(withAuditor(base(), confidential), withAuditor(base(), marking), people)
  expect(impact.widening).toEqual(["No longer · Approve outcomes stay confidential under Secret"])
})

test("turning off an independent step widens access", () => {
  const live = base()
  const draft = clone(live)
  const step = draft.objects[0]!.model.steps.find(item => item.independent)!
  step.independent = false
  expect(securityImpact(live, draft, people).widening).toEqual(["Remove separation · Requests · " + step.label + " needs someone other than the person who last acted"])
})

test("binding a pack permission to a role widens access", () => {
  const live = projectOf([makeDesign("receivables", "Receivables", "Finance", "")])
  live.duties.push({ id: "duty_clerk", label: "Clerk" })
  const draft = clone(live)
  const object = draft.objects[0]!
  const permission = Object.keys(object.bindings)[0]!
  object.bindings[permission] = "duty_clerk"
  expect(securityImpact(live, draft, people).widening).toContain("Gain · Role Clerk holds Receivables " + permission)
})
