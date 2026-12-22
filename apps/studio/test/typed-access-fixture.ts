import { existsSync } from "node:fs"
import { homedir } from "node:os"
import { join } from "node:path"
import type { DraftDeclaration } from "../exact/studio-schema.ts"
import { parseExpression } from "../exact/expression.ts"
import { projectOf } from "../scripts/studio-ontology.ts"

const pinned = join(homedir(), ".cache/norn-tools/cli-b60067dbcc")
if (existsSync(join(pinned, "norn")) || !Bun.which("norn", { PATH: process.env.PATH ?? "" }))
  process.env.PATH = pinned + ":" + (process.env.PATH ?? "")

export const definitionsDir = join(import.meta.dir, "../exact")
const text = { kind: "text", maxBytes: 120 } as const

export function typedAction(id: string): DraftDeclaration {
  const write = parseExpression("input.note", { "input.note": { type: text, source: "ctx.input.note" } })
  return { kind: "action", id, spec: { commands: [], bindings: [{ name: "parcel", mode: "pin", object: "Parcel" }],
    inputs: [{ name: "note", type: text }], writes: [{ binding: "parcel", property: "label", expression: write }],
    guards: [], links: [], ownedRows: [], timers: [], transfers: [] } }
}

export function typedAccess(namespace = "depot", extra: DraftDeclaration[] = []) {
  const project = projectOf([])
  project.duties.push({ id: "duty_clerk", label: "Clerk" }, { id: "duty_auditor", label: "Auditor" }, { id: "duty_viewer", label: "Viewer" })
  project.domains = [{ namespace, version: "1.0.0", scope: ["org", "environment"], access: namespace + ".reader", readerRoles: ["duty_clerk"],
    objects: [{ name: "Parcel", fields: ["id", "code", "label", "opened_by"].map(name => ({ name, type: text })),
      links: [], implements: ["canon.Catalog"], unique: [["code"]], ownedRows: [] }],
    interfaces: [], settings: [], declarations: [typedAction("approve"), typedAction("ship"),
      { kind: "policy", id: "reader", spec: { label: "Reader", readers: [], reveal: [], declassify: [],
        grants: [{ role: "duty_auditor", action: namespace + ".approve", when: [{ field: "code", equals: "open" }] }] } },
      { kind: "policy", id: "audit", spec: { label: "Audit", readers: ["duty_viewer"], grants: [], reveal: [], declassify: [] } },
      ...extra,
    ] }]
  return project
}
