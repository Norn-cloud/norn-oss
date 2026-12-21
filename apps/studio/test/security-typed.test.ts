import { expect, test } from "bun:test"
import { existsSync } from "node:fs"
import { homedir } from "node:os"
import { join } from "node:path"
import type { DraftDomain } from "../exact/studio-schema.ts"
import { compileProject } from "../scripts/studio-compile.ts"
import { typedSecurity } from "../scripts/security-source.ts"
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
  expect(artifacts.map(item => item.artifactId)).toContain("inventory.policy_audit.policy")
  expect(text).toContain("inventory.serial_number")
  const policy = artifacts.find(item => item.artifactId === "inventory.policy_audit.policy")!.payload as { rules: { actions: string[]; allOf: { role?: { anyOf: string[] } }[] }[] }
  expect(policy.rules.filter(rule => rule.allOf.some(cond => cond.role?.anyOf.includes("duty_auditor"))).map(rule => rule.actions[0]).sort())
    .toEqual(expect.arrayContaining([expect.stringContaining("reveal")]))
}, 60_000)

test("typed domains refuse action grants until their actions are lowered", () => {
  const draft = project([{ kind: "policy", id: "act", spec: { label: "Act", readers: [], grants: [{ role: "duty_clerk", action: "inventory.receive" }], reveal: [], declassify: [] } }])
  draft.domains![0]!.declarations.unshift({ kind: "action", id: "receive", spec: { label: "Receive", object: "Parcel" } })
  expect(() => typedSecurity(draft, draft.domains!)).toThrow("Action grants on Inventory publish once its actions are lowered.")
}, 60_000)
