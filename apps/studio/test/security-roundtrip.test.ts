import { expect, test } from "bun:test"
import { cpSync, existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { homedir, tmpdir } from "node:os"
import { join, resolve } from "node:path"
import type { DraftDeclaration } from "../exact/studio-schema.ts"
import { nativeCli } from "../scripts/native-cli.ts"
import { typedSecurity } from "../scripts/security-source.ts"
import { readSecurity, securityCatalogs, separationSummary } from "../exact/security-model.ts"
import { projectOf } from "../scripts/studio-ontology.ts"

const pinned = join(homedir(), ".cache/norn-tools/cli-b60067dbcc")
if (existsSync(join(pinned, "norn")) || !Bun.which("norn", { PATH: process.env.PATH ?? "" }))
  process.env.PATH = pinned + ":" + (process.env.PATH ?? "")

const fixture = resolve(import.meta.dir, "../../../fixtures/examples/studio-rebuild")
const target = /export const RequestsPolicy = Norn\.access\(purchasing, \{[\s\S]*?\n\}\)\n/
const text = { kind: "text", maxBytes: 256 } as const
const action = (id: string, ...bindings: [string, string, string][]): DraftDeclaration =>
  ({ kind: "action", id, spec: { bindings: bindings.map(([name, mode, object]) => ({ name, mode, object })) } })

function studioProject(independent = false) {
  const project = projectOf([])
  project.duties.push({ id: "member", label: "Member" }, { id: "manager", label: "Manager" })
  const object = (name: string, fields: { name: string; type: typeof text; marking?: string }[]) =>
    ({ name, fields, links: [], implements: [], unique: [], ownedRows: [] })
  project.domains = [{ namespace: "purchasing", version: "1.0.0", scope: ["org", "environment"], access: "purchasing.requests",
    objects: [object("Supplier", []), object("PurchaseRequest", [{ name: "requester", type: text }, ...(independent ? [{ name: "reviewer", type: text }, { name: "witness", type: text }] : []),
        { name: "internal_note", type: text, marking: "purchasing.internal_note" }]),
      object("DeliveryNotice", [])],
    interfaces: [], settings: [], declarations: [
      action("supplier_create", ["supplier", "produce", "Supplier"]),
      action("request_create", ["supplier", "pin", "Supplier"], ["request", "produce", "PurchaseRequest"]),
      action("request_submit", ["request", "pin", "PurchaseRequest"]),
      action("request_approve", ["request", "pin", "PurchaseRequest"]),
      action("request_reject", ["request", "pin", "PurchaseRequest"]),
      action("acknowledge", ["notice", "pin", "DeliveryNotice"]),
      { kind: "policy", id: "requests", spec: { label: "Requests", readers: [], declassify: [],
        grants: [...["supplier_create", "request_create", "request_submit"].map(id => ({ role: "member", action: "purchasing." + id })),
          ...["request_approve", "request_reject", "acknowledge"].map(id => ({ role: "manager", action: "purchasing." + id }))],
        reveal: [{ role: "manager", marking: "internal_note" }] } },
      ...["request_approve", "request_reject"].map((id): DraftDeclaration => ({ kind: "separation", id: "maker_checker_" + id, owner: "purchasing." + id,
        spec: { rule: "makerChecker", requesterField: "requester" } })),
      ...(independent ? [{ kind: "separation", id: "independent_actor_request_approve", owner: "purchasing.request_approve",
        spec: { rule: "independentActor", actorFields: ["requester", "reviewer", "witness"] } } satisfies DraftDeclaration] : []),
    ] }]
  return project
}

function compile(source: string) {
  const dir = mkdtempSync(join(tmpdir(), "norn-roundtrip-"))
  try {
    cpSync(fixture, dir, { recursive: true })
    writeFileSync(join(dir, "src/model.ts"), source)
    const result = Bun.spawnSync([nativeCli(), "compile", dir], { cwd: dir, timeout: 30_000 })
    if (result.exitCode !== 0) throw Error(result.stderr.toString() || result.stdout.toString())
    return JSON.parse(result.stdout.toString()) as { artifactId: string }[]
  } finally { rmSync(dir, { recursive: true, force: true }) }
}

test("Studio access declarations lower to the rebuild target's policy byte for byte", () => {
  const original = readFileSync(join(fixture, "src/model.ts"), "utf8")
  expect(original).toMatch(target)
  const project = studioProject()
  const lowered = typedSecurity(project, project.domains!)
  expect(lowered.statements.match(/Norn\.access\(/g)?.length).toBe(1)
  const statement = lowered.statements.replace("export const security0_requests = Norn.access(domain0,", "export const RequestsPolicy = Norn.access(purchasing,")
  const rebuilt = compile(original.replace(target, statement))
  const expected = compile(original)
  const policy = (artifacts: { artifactId: string }[]) => JSON.stringify(artifacts.find(item => item.artifactId === "purchasing.requests.policy"))
  expect(policy(rebuilt)).toBe(policy(expected))
  expect(JSON.stringify(rebuilt)).toBe(JSON.stringify(expected))
}, 60_000)

test("a three-person independence rule lowers exactly and reads in order", () => {
  const original = readFileSync(join(fixture, "src/model.ts"), "utf8")
  const widened = original.replace("    requester: T.text({ maxBytes: 256 }),\n", "    requester: T.text({ maxBytes: 256 }),\n    reviewer: T.text({ maxBytes: 256 }),\n    witness: T.text({ maxBytes: 256 }),\n")
  const targetSource = widened.replace('  reveal: { manager: ["purchasing.internal_note"] },\n',
    '  separationOfDuties: [{ kind: "independentActor", action: Approve, actorFields: ["requester", "reviewer", "witness"] }],\n  reveal: { manager: ["purchasing.internal_note"] },\n')
  expect(targetSource).not.toBe(widened)
  const project = studioProject(true)
  const statement = typedSecurity(project, project.domains!).statements
    .replace("export const security0_requests = Norn.access(domain0,", "export const RequestsPolicy = Norn.access(purchasing,")
  expect(JSON.stringify(compile(widened.replace(target, statement)))).toBe(JSON.stringify(compile(targetSource)))
  const rule = readSecurity(project).separations.find(item => item.id === "independent_actor_request_approve")!
  expect(separationSummary(rule, securityCatalogs(project).find(item => item.namespace === "purchasing")))
    .toBe("Request Approve must be done by someone independent of Requester, Reviewer and Witness.")
}, 60_000)
