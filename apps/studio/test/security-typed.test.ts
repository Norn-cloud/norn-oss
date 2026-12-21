import { expect, test } from "bun:test"
import { existsSync } from "node:fs"
import { homedir } from "node:os"
import { join } from "node:path"
import type { DraftDomain } from "../exact/studio-schema.ts"
import { compileProject } from "../scripts/studio-compile.ts"
import { parseExpression } from "../exact/expression.ts"
import { projectOf } from "../scripts/studio-ontology.ts"

const pinned = join(homedir(), ".cache/norn-tools/cli-b60067dbcc")
if (existsSync(join(pinned, "norn")) || !Bun.which("norn", { PATH: process.env.PATH ?? "" }))
  process.env.PATH = pinned + ":" + (process.env.PATH ?? "")

const text = { kind: "text", maxBytes: 120 } as const
function project(extra: DraftDomain["declarations"] = []) {
  const result = projectOf([])
  result.duties.push({ id: "duty_clerk", label: "Clerk" }, { id: "duty_auditor", label: "Auditor" })
  result.domains = [{ namespace: "inventory", version: "1.0.0", scope: ["org", "environment"], access: "inventory.reader", readerRoles: ["duty_clerk"],
    objects: [{ name: "Parcel", fields: [{ name: "id", type: text }, { name: "code", type: text }, { name: "label", type: text }, { name: "serial", type: text }], links: [], implements: ["canon.Catalog"], unique: [["code"]], ownedRows: [] }],
    interfaces: [], settings: [], declarations: [
      { kind: "marking", id: "serial_number", spec: { label: "Serial number", severity: "high", mask: { kind: "redacted" }, fields: [{ object: "Parcel", field: "serial" }], confidentialOutcomes: [] } },
      { kind: "policy", id: "audit", spec: { label: "Audit", readers: ["duty_auditor"], grants: [], reveal: [{ role: "duty_auditor", marking: "serial_number" }], declassify: [] } },
      ...extra,
    ] }]
  return result
}

type Artifact = { artifactId: string; payload: Record<string, unknown> }
test("typed domains publish Studio markings and reveal policies through the domain lowering", () => {
  const compiled = compileProject(join(import.meta.dir, "../exact"), { id: "company", environmentId: "dev" }, project(), [{ id: "alex", name: "ALEX" }])
  const artifacts = JSON.parse(compiled.artifacts) as Artifact[]
  const text = JSON.stringify(artifacts)
  expect(compiled.receipt).toMatch(/^[a-f0-9]{64}$/)
  expect(artifacts.map(item => item.artifactId)).toContain("inventory.audit.policy")
  expect(text).toContain("inventory.serial_number")
  const policy = artifacts.find(item => item.artifactId === "inventory.audit.policy")!.payload as { rules: { actions: string[]; allOf: { role?: { anyOf: string[] } }[] }[] }
  expect(policy.rules.filter(rule => rule.allOf.some(cond => cond.role?.anyOf.includes("duty_auditor"))).map(rule => rule.actions[0]).sort())
    .toEqual(expect.arrayContaining([expect.stringContaining("reveal")]))
}, 60_000)

function approving(policy: string) {
  const text120 = { type: { kind: "text", maxBytes: 120 } as const, source: "" }
  const write = parseExpression("input.note", { "input.note": { ...text120, source: "ctx.input.note" } })
  const draft = project([
    { kind: "policy", id: policy, spec: { label: "Approvers", readers: [], grants: [{ role: "duty_auditor", action: "inventory.approve" }], reveal: [], declassify: [] } },
    { kind: "separation", id: "maker_checker_approve", owner: "inventory.approve", spec: { rule: "makerChecker", requesterField: "code" } },
  ])
  draft.domains![0]!.declarations.unshift({ kind: "action", id: "approve", spec: { commands: [], bindings: [{ name: "parcel", mode: "pin", object: "Parcel" }],
    inputs: [{ name: "note", type: { kind: "text", maxBytes: 120 } }], writes: [{ binding: "parcel", property: "label", expression: write }],
    guards: [], links: [], ownedRows: [], timers: [], transfers: [] } })
  return draft
}

test("the action's own policy carries its grants, its members and its maker-checker", () => {
  const compiled = compileProject(join(import.meta.dir, "../exact"), { id: "company", environmentId: "dev" }, approving("reader"), [{ id: "alex", name: "ALEX" }])
  const artifacts = JSON.parse(compiled.artifacts) as Artifact[]
  const action = artifacts.find(item => item.artifactId === "inventory.approve.action")!.payload as { access?: { artifactId?: string } }
  expect(action.access?.artifactId).toBe("inventory.reader.policy")
  const policy = artifacts.find(item => item.artifactId === "inventory.reader.policy")!.payload as { rules: { ruleId: string; actions: string[]; allOf: Record<string, unknown>[] }[] }
  const approve = policy.rules.find(rule => rule.actions.includes("inventory.approve"))!
  expect(JSON.stringify(approve.allOf)).toContain("duty_auditor")
  expect(JSON.stringify(approve.allOf)).toContain("duty_clerk")
  expect(JSON.stringify(approve.allOf)).toContain("principalAttribute")
}, 60_000)

test("a grant or separation in a policy the action does not use is refused", () => {
  expect(() => compileProject(join(import.meta.dir, "../exact"), { id: "company", environmentId: "dev" }, approving("approvers"), [{ id: "alex", name: "ALEX" }]))
    .toThrow("Approve is admitted through inventory.reader; a grant in Approvers has no effect. Grant it in that policy.")
}, 60_000)
