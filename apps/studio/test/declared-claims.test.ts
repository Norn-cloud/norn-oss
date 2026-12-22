import { describe, expect, test } from "bun:test"
import type { Blueprint, DraftDeclaration } from "../exact/studio-schema.ts"
import { claimWording, constraintChanges, relationChanges, tuples, widens } from "../exact/access-relation.ts"
import { localizeBehavior } from "../exact/behavior-locale.ts"
import { recordsAdapter, relationAccess } from "../exact/records.ts"
import { checkSecurity, readSecurity, securityDomain } from "../exact/security-model.ts"
import { principalsOf } from "../scripts/access-principals.ts"
import { authorAccess, type PolicyControls } from "../scripts/rebuild/security-controls.ts"
import { securityImpact } from "../scripts/security-impact.ts"
import { securityLowering } from "../scripts/security-source.ts"
import { actionSummary } from "../scripts/studio-action-overview.ts"
import { actionSpec } from "../scripts/studio-actions.ts"
import { draftRelation } from "../scripts/studio-compile.ts"
import { resolveApps } from "../scripts/studio-ontology.ts"
import { exactDir, studioHarness } from "./studio-harness.ts"
import { definitionsDir, typedAccess } from "./typed-access-fixture.ts"

const app = "requests", ns = "company_requests"
const arabicClaim = "إقرار مُعلن، لا يُفرض عند تشغيل الإجراء"
const claims = (namespace: string, action: string, approval: string): DraftDeclaration[] => [
  { kind: "separation", id: "prior_approval", owner: namespace + "." + action, spec: { rule: "priorApproval", approvalActions: [namespace + "." + approval] } },
  { kind: "separation", id: "emergency_stop", owner: namespace + "." + action, spec: { rule: "emergencyStop" } },
]

async function requests() {
  const h = studioHarness()
  await h.run("apps", "+records", "create", { title: "Requests", workflow: "approval" })
  const plain: Blueprint = structuredClone(h.project())
  const project = h.project()
  securityDomain(project, ns).declarations.push(...claims(ns, "approve", "submit"))
  return { h, plain, project, declare: () => h.store.save(h.host.editor, h.store.draft("alex").stamp, project) }
}

describe("declared claims", () => {
  test("an author can add only the rules the cell enforces", async () => {
    const { h } = await requests()
    try {
      await h.run("separation", "+", "choose", { action: ns + ".approve" }, app)
      const panel = h.view("separation", "new:" + ns + ".approve", app)
      expect(panel.fields.find(field => field.key === "rule")!.options.map(option => option.id)).toEqual(["makerChecker", "independentActor"])
      expect(panel.fields.some(field => field.key === "approval")).toBe(false)
      for (const rule of ["priorApproval", "emergencyStop"])
        expect(await h.refused("separation", "new:" + ns + ".approve", "save", { rule }, app)).toBe("Check the value of rule.")
      expect(readSecurity(h.project()).separations).toEqual([])
    } finally { h.close() }
  }, 60_000)

  test("a model that already declares them keeps both in the source and in the compiled policy", async () => {
    const { h, project } = await requests()
    try {
      const members = securityLowering(project, checkSecurity(project)).policyMembers(ns, [ns + ".approve", ns + ".submit"])
      expect(members).toContain(`{ kind: "priorApproval", action: "${ns}.approve", approvalActions: ["${ns}.submit"], lifecycle: "stage" }`)
      expect(members).toContain(`{ kind: "emergencyStop", action: "${ns}.approve", lifecycle: "stage" }`)
      expect(draftRelation(exactDir, project).claims.map(claim => [claim.kind, claim.action, claim.approvals])).toEqual([
        ["priorApproval", ns + ".approve", [ns + ".submit"]], ["emergencyStop", ns + ".approve", []]])
    } finally { h.close() }
  }, 60_000)

  test("the relation gives them no constraint, so adding or removing one never widens or narrows access", async () => {
    const { h, plain, project } = await requests()
    try {
      const before = draftRelation(exactDir, plain), after = draftRelation(exactDir, project)
      expect(after.constraints).toEqual(before.constraints)
      expect(after.grants).toEqual(before.grants)
      for (const [from, to] of [[before, after], [after, before]] as const) {
        const access = relationChanges(tuples(from, principalsOf(plain)), tuples(to, principalsOf(plain))), rules = constraintChanges(from, to)
        expect([access, rules, widens(access, rules)]).toEqual([[], [], false])
      }
      const [live, draft] = [{ project, relation: after }, { project: plain, relation: before }]
      expect(securityImpact(live, draft, [])).toEqual({ lines: [], widening: [], narrowing: [] })
      const design = resolveApps(project)[0]!
      const offers = async (relation: typeof before) => (await recordsAdapter(design, relationAccess(ns, relation)).load({ actor: "user:kim", roles: project.duties.map(duty => duty.id),
        practice: false, read: async () => [{ id: "r1", version: 1, state: "pending", values: { name: "A", stage: "pending", created_by: "user:pat", updated_by: "user:pat", revision: 1 } }] })).rows[0]!.offers.map(offer => offer.id)
      const offered = await offers(before)
      expect(offered).toContain("approve")
      expect(await offers(after)).toEqual(offered)
    } finally { h.close() }
  }, 60_000)

  test("every matrix lists them beside unchanged cells", async () => {
    const { h, declare } = await requests()
    const shown = [{ id: "priorApproval:" + ns + ".approve:record", label: "Approve", kind: "priorApproval" as const, approvals: "Submit for review" },
      { id: "emergencyStop:" + ns + ".approve:record", label: "Approve", kind: "emergencyStop" as const, approvals: "" }]
    try {
      const sections = ["security", "roles", "people"]
      const matrix = (section: string) => h.view(section, section === "security" ? "@" : "", app).matrices[0]!
      const before = sections.map(matrix)
      expect(before.map(item => item.claims)).toEqual([[], [], []])
      declare()
      for (const [index, section] of sections.entries()) {
        const { claims: listed, ...rest } = matrix(section)
        const { claims: _, ...prior } = before[index]!
        expect(rest).toEqual(prior)
        expect(listed.map(claim => [claim.kind, claim.label])).toEqual(shown.map(claim => [claim.kind, "Approve"]))
      }
      expect(matrix("security").claims.map(claim => claim.approvals)).toEqual(shown.map(claim => claim.approvals))
      const contract = await Bun.file(new URL("../exact/permissions.contract", import.meta.url)).text()
      expect(contract).toContain("DeclaredClaims(claims=matrix.claims)")
    } finally { h.close() }
  }, 60_000)

  test("the separation page names them as claims in English and Arabic and still deletes them", async () => {
    const { h, declare } = await requests()
    try {
      declare()
      const english = ["Approve · Prior approval by Submit for review. " + claimWording + ".", "Approve · Emergency stop. " + claimWording + "."]
      const arabic = ["Approve · موافقة مسبقة من Submit for review. " + arabicClaim + ".", "Approve · إيقاف طارئ. " + arabicClaim + "."]
      const page = h.view("separation", "", app)
      expect(page.notes).toEqual(english)
      const local = localizeBehavior(page, "ar")
      expect(local.notes).toEqual(arabic)
      const listed = (panel: typeof page) => panel.rows.filter(row => row.id.startsWith("rule:")).map(row => [row.label, row.detail])
      expect(listed(page)).toEqual([["Prior approval · Approve", english[0]!], ["Emergency stop · Approve", english[1]!]])
      expect(listed(local)).toEqual([["موافقة مسبقة · Approve", arabic[0]!], ["إيقاف طارئ · Approve", arabic[1]!]])
      const rule = h.view("separation", "rule:prior_approval", app)
      expect([rule.heading, rule.description]).toEqual(["Prior approval", english[0]!])
      const localRule = localizeBehavior(rule, "ar-EG")
      expect([localRule.heading, localRule.description]).toEqual(["موافقة مسبقة", arabic[0]!])
      expect(localizeBehavior(rule, "en")).toBe(rule)
      await h.run("separation", "rule:prior_approval", "delete", {}, app)
      expect(readSecurity(h.project()).separations.map(item => item.id)).toEqual(["emergency_stop"])
    } finally { h.close() }
  }, 60_000)

  test("the action summary states them after the requirements in English and Arabic", () => {
    const project = typedAccess("depot", claims("depot", "ship", "approve"))
    const domain = project.domains![0]!, ship = domain.declarations.find(item => item.id === "ship")!
    const summary = (arabic: boolean) => actionSummary(project, definitionsDir, domain, actionSpec(ship), "ship", arabic)
    expect(summary(false)).toEndWith(". " + claimWording + ": Prior approval by Approve, Emergency stop.")
    expect(summary(false).split("Requires ")[1]!.split(". ")[0]).toBe("Note, Parcel")
    expect(summary(true)).toEndWith(". " + arabicClaim + ": موافقة مسبقة من Approve، إيقاف طارئ.")
  }, 60_000)

  test("the rebuild driver reports a claim it cannot author instead of claiming the policy", async () => {
    const h = studioHarness()
    try {
      await h.run("ontology", "+", "save", { namespace: "depot", access: "__new__", accessId: "desk" })
      await h.run("ontology", "depot/object/+", "save", { name: "Parcel" })
      const controls: PolicyControls = { markings: [], access: { policyId: "depot.desk", separationOfDuties: [
        { kind: "priorApproval", action: "depot.ship", approvalActions: ["depot.approve"], lifecycle: "status" }, { kind: "emergencyStop", action: "depot.ship", lifecycle: "status" }] } }
      const ui = { view: async (target: string, section: string, item: string) => h.view(section, item, target),
        submit: async (panel: ReturnType<typeof h.view>, command: string, values: Record<string, string>) => ({ ok: true, ...await h.run(panel.section, panel.item, command, values, panel.app) }) }
      expect(await authorAccess(ui as unknown as Parameters<typeof authorAccess>[0], controls, new Set())).toBe("no control declares emergencyStop or priorApproval")
      expect(readSecurity(h.project()).separations).toEqual([])
    } finally { h.close() }
  }, 60_000)
})
