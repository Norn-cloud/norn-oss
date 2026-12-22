import { describe, expect, test } from "bun:test"
import type { Blueprint } from "../exact/studio-schema.ts"
import { accessRelation, constraintChanges, holds } from "../exact/access-relation.ts"
import { securityDomain, type PolicySpec } from "../exact/security-model.ts"
import { projectOf } from "../scripts/studio-ontology.ts"
import { makeDesign } from "../scripts/studio-project.ts"
import { fakeCell } from "./fake-cell.ts"
import { typedAccess, typedAction } from "./typed-access-fixture.ts"

const app = () => makeDesign("records", "Requests", "Operations", "requests")
const base = (audit?: Partial<PolicySpec>): Blueprint => {
  const project = projectOf([app()])
  const source = project.objects[0]!.source
  project.duties.push({ id: "auditor", label: "Auditor" })
  if (audit) securityDomain(project, source).declarations.push(
    { kind: "marking", id: "secret", spec: { label: "Secret", severity: "high", mask: { kind: "redacted" }, fields: [{ object: "Record", field: "name" }], confidentialOutcomes: [] } },
    { kind: "policy", id: "audit", spec: { label: "Audit", readers: [], grants: [], reveal: [], declassify: [], ...audit } })
  return project
}
const ns = base().objects[0]!.source
const full = { readers: ["auditor"], grants: [{ role: "auditor", action: ns + ".approve" }], reveal: [{ role: "auditor", marking: "secret" }] }

describe("a policy the cell already installed", () => {
  test("cannot be emptied by a release, because the cell would keep its reveal and reads", async () => {
    const cell = fakeCell()
    try {
      cell.save(base(full))
      await cell.publish()
      cell.save(base({ grants: full.grants }))
      await expect(cell.review()).rejects.toThrow(ns + ".policy_audit stays active in the cell")
      expect(holds(accessRelation(cell.installed().artifacts), "auditor", "reveal", ns + ".secret")).toHaveLength(1)
      expect(holds(cell.store.publishedRelation(), "auditor", "reveal", ns + ".secret")).toHaveLength(1)
      cell.save(base({ ...full, reveal: [] }))
      await cell.publish()
      expect(holds(accessRelation(cell.installed().artifacts), "auditor", "reveal", ns + ".secret")).toEqual([])
    } finally { cell.close() }
  }, 120_000)

  test("blocks restoring a release that predates it or its reveal", async () => {
    const cell = fakeCell()
    try {
      cell.save(base())
      await cell.publish()
      cell.save(base(full))
      await cell.publish()
      expect(() => cell.restore(1)).toThrow("Policy Audit is live, and the cell keeps every installed policy.")
      expect(cell.store.draft("alex").saved).toBe(false)
      cell.save(base({ ...full, reveal: [] }))
      await cell.publish()
      expect(cell.restore(2).saved).toBe(true)
    } finally { cell.close() }
    const second = fakeCell()
    try {
      second.save(base({ grants: full.grants }))
      await second.publish()
      second.save(base(full))
      await second.publish()
      expect(() => second.restore(1)).toThrow(ns + ".policy_audit stays active in the cell")
      expect(second.store.draft("alex").saved).toBe(false)
    } finally { second.close() }
  }, 120_000)

  test("stays in the published relation after a release that does not compile it, and blocks the next one", async () => {
    const cell = fakeCell()
    try {
      cell.save(typedAccess())
      await cell.publish()
      const orphan = structuredClone(cell.installed().artifacts.filter(item => item.artifactId === "depot.audit.policy"))
      const renamed = JSON.parse(JSON.stringify(orphan).replaceAll("depot.audit", "depot.legacy")) as typeof orphan
      const next = typedAccess()
      next.duties.push({ id: "extra", label: "Extra" })
      cell.save(next)
      const reviewed = await cell.review()
      cell.install(renamed)
      await cell.store.publish({ id: "alex", publish: true, assign: true }, reviewed.stamp, reviewed.reviewed.digest, cell.native, async () => true, cell.session)
      expect(cell.store.publishedRelation().policies.map(policy => policy.id)).toContain("depot.legacy")
      const third = structuredClone(next)
      third.duties.push({ id: "other", label: "Other" })
      cell.save(third)
      await expect(cell.review()).rejects.toThrow("depot.legacy stays active in the cell")
    } finally { cell.close() }
  }, 120_000)

  test("a removed action leaves no lasting difference, because no installed rule runs it", async () => {
    const cell = fakeCell()
    try {
      const guarded = typedAction("stamp")
      guarded.spec.guards = [{ refusal: "blocked", payload: {}, expression: { op: "bool", args: [false] } }]
      const refusal = { kind: "refusal", id: "blocked", spec: { status: "precondition", message: "Blocked", payload: [] } }
      cell.save(typedAccess("depot", [guarded, refusal]))
      await cell.publish()
      cell.save(typedAccess())
      await cell.publish()
      const live = cell.store.publishedRelation()
      expect(live.actions.map(action => action.id)).toContain("depot.stamp")
      expect(live.grants.filter(grant => grant.target === "depot.stamp")).toEqual([])
      const draft = accessRelation(JSON.parse(cell.store.compilation(typedAccess()).artifacts))
      expect(constraintChanges(live, draft)).toEqual([])
    } finally { cell.close() }
  }, 120_000)

  test("shows a person who gains or loses a role granted only by a policy under the area it reaches", async () => {
    const cell = fakeCell()
    try {
      cell.save(base(full))
      await cell.publish()
      const rows = async (label: string) => (await cell.review()).reviewed.groups.find(group => group.label === label)?.rows.map(row => row.label) ?? []
      const assigned = base(full)
      assigned.assignments.push({ user: "pat", duty: "auditor" })
      cell.save(assigned)
      expect(await rows("Access granted")).toEqual(["Pat · Requests · Auditor · auditor"])
      expect(await rows("Access removed")).toEqual([])
      await cell.publish()
      cell.save(base(full))
      expect(await rows("Access granted")).toEqual([])
      expect(await rows("Access removed")).toEqual(["Pat · Requests · Auditor · auditor"])
    } finally { cell.close() }
  }, 120_000)

  test("cannot be saved with nothing left in it, and is never told to be deleted", async () => {
    const cell = fakeCell()
    try {
      cell.save(base({}))
      await expect(cell.review()).rejects.toThrow("or delete it")
      cell.save(base(full))
      await cell.publish()
      expect(() => cell.save(base({}))).toThrow("Policy Audit is live, and the cell keeps every installed policy. The engine refuses an empty policy")
      expect(cell.store.draft("alex").saved).toBe(false)
    } finally { cell.close() }
  }, 120_000)
})
