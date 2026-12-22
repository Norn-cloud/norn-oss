import { expect, test } from "bun:test"
import type { Blueprint } from "../exact/studio-schema.ts"
import { securityImpact } from "../scripts/security-impact.ts"
import { draftRelation } from "../scripts/studio-compile.ts"
import { exactDir, studioHarness } from "./studio-harness.ts"

type Harness = ReturnType<typeof studioHarness>
const people = [{ id: "kim", name: "Kim" }, { id: "sam", name: "Sam" }, { id: "pat", name: "Pat" }]
const app = "requests"
const ns = "company_requests"

async function impact(build: (h: Harness) => Promise<unknown>, edit: (h: Harness) => Promise<unknown>, kind = "records") {
  const h = studioHarness()
  try {
    if (kind === "records") await h.run("apps", "+records", "create", { title: "Requests", workflow: "approval" })
    else await h.run("apps", "+" + kind, "create", { title: "Till" })
    await build(h)
    const live: Blueprint = structuredClone(h.project())
    await edit(h)
    const draft = h.project()
    return securityImpact({ project: live, relation: draftRelation(exactDir, live) }, { project: draft, relation: draftRelation(exactDir, draft) }, people)
  } finally { h.close() }
}
const security = (h: Harness, item: string, command: string, values: Record<string, string> = {}) => h.run("security", item, command, values, app)
const auditor = async (h: Harness, assign = true) => {
  await security(h, "+role", "create-role", { label: "Auditor", key: "auditor" })
  await security(h, "+policy", "create-policy", { label: "Audit", key: "audit", reader: "auditor" })
  if (assign) await h.run("people", "+", "save", { user: "kim", duty: "auditor" }, app)
}
const grant = (h: Harness, values: Record<string, string>) => security(h, "policy:audit", "save", values)
const secret = (h: Harness, outcome = "no") => h.run("markings", "+", "save", { label: "Secret", key: "secret", "field:Record:name": "yes", ["outcome:" + ns + ".approve"]: outcome }, app)

test("no change reports nothing", async () => {
  const result = await impact(async h => {
    await auditor(h)
    await secret(h, "yes")
    await grant(h, { ["act:auditor:" + ns + ".approve"]: "yes", "reveal:auditor:secret": "yes" })
  }, async () => {})
  expect(result).toEqual({ lines: [], widening: [], narrowing: [] })
}, 120_000)

test("a new role, grant and assignment widens access for the role and the person", async () => {
  const result = await impact(async () => {}, async h => {
    await auditor(h)
    await grant(h, { ["act:auditor:" + ns + ".approve"]: "yes" })
  })
  expect(result.widening).toContain("Gain · Role Auditor · can approve in Requests")
  expect(result.widening).toContain("Gain · Kim · can approve in Requests")
  expect(result.narrowing).toEqual([])
}, 120_000)

test("revoking a grant narrows access", async () => {
  const result = await impact(async h => {
    await auditor(h)
    await grant(h, { ["act:auditor:" + ns + ".approve"]: "yes" })
  }, h => grant(h, { ["act:auditor:" + ns + ".approve"]: "no" }))
  expect(result.narrowing).toContain("Lose · Role Auditor · can approve in Requests")
  expect(result.narrowing).toContain("Lose · Kim · can approve in Requests")
  expect(result.widening).toEqual([])
}, 120_000)

test("an unconditional grant beside a conditional one loosens access", async () => {
  const result = await impact(async h => {
    await auditor(h)
    await security(h, "policy:audit", "add-condition", { when_role: "auditor", when_action: ns + ".approve", when_field: "name", when_value: "Small" })
  }, h => grant(h, { ["act:auditor:" + ns + ".approve"]: "yes" }))
  expect(result.widening).toContain("Loosen · Role Auditor · can approve in Requests · was only when Name is Small, now always")
  expect(result.narrowing).toEqual([])
}, 120_000)

test("a grant to a role nobody holds yet widens access", async () => {
  const result = await impact(h => auditor(h, false), h => grant(h, { ["act:auditor:" + ns + ".approve"]: "yes" }))
  expect(result.widening).toContain("Gain · Role Auditor · can approve in Requests")
  expect(result.widening.some(line => line.startsWith("Gain · Kim"))).toBe(false)
}, 120_000)

test("an assignment alone widens access for the person", async () => {
  const result = await impact(async h => {
    await auditor(h, false)
    await grant(h, { ["act:auditor:" + ns + ".approve"]: "yes" })
  }, h => h.run("people", "+", "save", { user: "pat", duty: "auditor" }, app))
  expect(result.widening).toContain("Gain · Pat · can approve in Requests")
  expect(result.widening.some(line => line.startsWith("Gain · Role"))).toBe(false)
}, 120_000)

test("a new marking narrows and a reveal grant widens", async () => {
  const marked = await impact(async () => {}, h => secret(h))
  expect(marked.narrowing).toContain("Add · Name on Requests carries Secret")
  expect(marked.widening).toEqual([])
  const revealed = await impact(async h => { await auditor(h); await secret(h) }, h => grant(h, { "reveal:auditor:secret": "yes" }))
  expect(revealed.widening).toContain("Gain · Kim · can see Secret unmasked")
}, 120_000)

test("a share grant for a role that cannot read widens access", async () => {
  const result = await impact(async h => { await auditor(h); await secret(h) }, h => grant(h, { "share:auditor:secret": "yes" }))
  expect(result.widening).toContain("Gain · Role Auditor · can share Secret outside its marking")
}, 120_000)

test("removing maker-checker separation loosens the action", async () => {
  const separate = async (h: Harness) => {
    await h.run("separation", "+", "choose", { action: ns + ".approve" }, app)
    await h.run("separation", "new:" + ns + ".approve", "save", { rule: "makerChecker", field: "created_by" }, app)
  }
  const removed = await impact(separate, async h => {
    const rule = h.view("separation", "", app).rows.find(row => row.id.startsWith("rule:"))!.id
    await h.run("separation", rule, "delete", {}, app)
  })
  expect(removed.widening).toContain("Loosen · Role Reviewer · can approve in Requests · was only when the caller is not the person in Created by, now always")
  const added = await impact(async () => {}, separate)
  expect(added.narrowing).toContain("Tighten · Role Reviewer · can approve in Requests · was always, now only when the caller is not the person in Created by")
  expect(added.narrowing.filter(entry => entry.includes("now always"))).toEqual([])
  expect(added.widening).toEqual([])
}, 120_000)

test("dropping a confidential outcome widens access", async () => {
  const result = await impact(h => secret(h, "yes"), h => h.run("markings", "marking:secret", "save", { ["outcome:" + ns + ".approve"]: "no" }, app))
  expect(result.widening).toContain("Remove · Approve outcomes stay confidential under Secret")
}, 120_000)

test("turning off an independent step widens access", async () => {
  const result = await impact(async () => {}, h => h.run("workflow", "approve", "save", { independent: "no" }, app))
  expect(result.widening).toContain("Remove · Approve checks independent step")
}, 120_000)

test("weakening a record separation rule in place widens access", async () => {
  const rule = (kind: string) => ({ kind, on: "approve", label: "Four eyes", key: "four_eyes" })
  const result = await impact(h => h.run("rules", "+", "save", rule("different_both"), app),
    h => h.run("rules", "four_eyes", "save", { kind: "different_creator" }, app))
  expect(result.widening).toContain("Change · Approve checks four eyes differently")
}, 120_000)

test("a group member gains a pack action with no policy change", async () => {
  const result = await impact(async h => {
    await h.run("groups", "+", "save", { label: "Counters", key: "counters" }, "cash-count")
    await h.run("groups", "counters", "add-duty", { duty: "supervisor" }, "cash-count")
  }, h => h.run("groups", "counters", "add-member", { member: "kim" }, "cash-count"), "cash-count")
  expect(result.widening.some(line => line.startsWith("Gain · Kim · can"))).toBe(true)
  expect(result.widening.some(line => line.startsWith("Gain · Role"))).toBe(false)
}, 120_000)
