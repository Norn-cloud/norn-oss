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
  expect(impact.narrowing).toEqual(["Lose · Kim · can approve Requests (Auditor)"])
  expect(impact.widening).toEqual([])
})

test("a loosened condition widens and a stricter one narrows", () => {
  const live = withAuditor(base(), { ...auditors(), spec: { ...auditors().spec,
    grants: [{ role: "duty_auditor", action: ns + ".approve", when: [{ field: "name", equals: "Small" }] }] } })
  const draft = withAuditor(base(), auditors())
  const loosened = securityImpact(live, draft, people)
  expect(loosened.widening).toEqual(["Loosen · Kim · can approve Requests (Auditor) · was only when Title is Small, now always"])
  expect(securityImpact(draft, live, people).narrowing).toEqual(["Tighten · Kim · can approve Requests (Auditor) · was always, now only when Title is Small"])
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
  expect(impact.widening).toEqual(["Gain · Kim · can see Secret unmasked (Auditor)", "Title on Requests becomes visible to Auditor"])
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
