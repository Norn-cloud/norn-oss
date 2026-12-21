import { expect, test } from "bun:test"
import { compileSource } from "./native-compile.ts"
import { accessRelation, admits } from "../exact/access-relation.ts"
import type { DraftDeclaration } from "../exact/studio-schema.ts"
import { parseExpression } from "../exact/expression.ts"
import { domainProgram } from "../scripts/model-source.ts"
import { runScenario } from "../scripts/security-disclosure.ts"
import { typedSecurity } from "../scripts/security-source.ts"
import { projectOf } from "../scripts/studio-ontology.ts"

const text = (maxBytes: number) => ({ kind: "text", maxBytes }) as const
const scope = { "input.code": { type: text(64), source: "ctx.input.code" }, actor: { type: text(256), source: "ctx.actor.id" } }
const write = (property: string, expression: string, binding = "parcel") => ({ binding, property, expression: parseExpression(expression, scope) })
const action = (id: string, mode: "pin" | "produce", writes: ReturnType<typeof write>[]): DraftDeclaration => ({ kind: "action", id, spec: {
  commands: [], bindings: [{ name: "parcel", mode, object: "Parcel" }], inputs: [{ name: "code", type: text(64) }], writes,
  guards: [], links: [], ownedRows: [], timers: [], transfers: [] } })

function project() {
  const draft = projectOf([])
  draft.duties.push(...["clerk", "opener", "inspector", "auditor"].map(id => ({ id, label: id[0]!.toUpperCase() + id.slice(1) })))
  draft.domains = [{ namespace: "inventory", version: "1.0.0", scope: ["org", "environment"], access: "inventory.desk", readerRoles: ["clerk"],
    objects: [{ name: "Parcel", fields: [{ name: "code", type: text(64) }, { name: "opened_by", type: text(256) }], links: [], implements: ["core.Process"], unique: [], ownedRows: [] }],
    interfaces: [], settings: [], declarations: [
      action("open", "produce", [write("code", "input.code"), write("opened_by", "actor")]),
      action("review", "pin", [write("code", "input.code")]),
      { kind: "policy", id: "desk", spec: { label: "Desk", readers: [], reveal: [], declassify: [],
        grants: [{ role: "opener", action: "inventory.open" }, { role: "inspector", action: "inventory.review" }] } },
      { kind: "policy", id: "audit", spec: { label: "Audit", readers: ["auditor"], grants: [], reveal: [], declassify: [] } },
      { kind: "separation", id: "maker_checker_review", owner: "inventory.review", spec: { rule: "makerChecker", requesterField: "opened_by" } },
    ] }]
  return draft
}

test("the cell admits exactly the actions Studio shows for each role", () => {
  const draft = project()
  const lowered = typedSecurity(draft, draft.domains!)
  const source = domainProgram(lowered.domains) + lowered.statements
  const relation = accessRelation(compileSource(source))
  const seeded = { code: "c1", opened_by: "opener-user" }
  const shown = new Set(["clerk", "opener", "inspector", "auditor"].flatMap(role => ["inventory.open", "inventory.review"]
    .filter(action => admits(relation, [role], "run", action, action === "inventory.open" ? {} : seeded, role + "-user")).map(action => role + ":" + action)))
  const steps: object[] = []
  let key = 0
  const step = (actionId: string, role: string, parcel: string) => {
    steps.push({ op: "action", actionId, idempotencyKey: "cell-" + ++key, actor: { userId: role + "-user", roles: [role] },
      input: { ids: { parcel }, input: { code: "c" + key } }, expect: { ok: true } })
    return steps.length - 1
  }
  step("inventory.open", "opener", "seed")
  const attempts = ["clerk", "opener", "inspector", "auditor"].flatMap(role => ["inventory.open", "inventory.review"].map(actionId =>
    ({ key: role + ":" + actionId, at: step(actionId, role, actionId === "inventory.open" ? "new-" + role : "seed") })))
  const reported = runScenario(source, steps)
  expect(reported[0]!.passed).toBe(true)
  const outcome = (index: number) => reported[index]!.passed ? "admitted" : /refused \(403\)/.test(reported[index]!.error ?? "") ? "refused" : reported[index]!.error
  expect(Object.fromEntries(attempts.map(item => [item.key, outcome(item.at)])))
    .toEqual(Object.fromEntries(attempts.map(item => [item.key, shown.has(item.key) ? "admitted" : "refused"])))
  expect([...shown].filter(item => item.startsWith("clerk:")).sort()).toEqual(["clerk:inventory.open", "clerk:inventory.review"])
  expect([...shown].some(item => item.startsWith("auditor:"))).toBe(false)
}, 120_000)

test("the maker is refused on the cell through every role that can run the action", () => {
  const draft = project()
  const lowered = typedSecurity(draft, draft.domains!)
  const attempt = (key: string, userId: string, roles: string[], actionId: string, parcel: string) =>
    ({ op: "action", actionId, idempotencyKey: key, actor: { userId, roles }, input: { ids: { parcel }, input: { code: key } }, expect: { ok: true } })
  const steps = [
    attempt("m-1", "maker", ["clerk"], "inventory.open", "p1"),
    attempt("m-2", "both", ["opener", "inspector"], "inventory.open", "p2"),
    attempt("m-3", "maker", ["clerk"], "inventory.review", "p1"),
    attempt("m-4", "both", ["opener", "inspector"], "inventory.review", "p2"),
    attempt("m-5", "checker", ["inspector"], "inventory.review", "p1"),
  ]
  const reported = runScenario(domainProgram(lowered.domains) + lowered.statements, steps)
  expect(reported.map(item => item.passed ? "admitted" : /refused \(403\)/.test(item.error ?? "") ? "refused" : item.error))
    .toEqual(["admitted", "admitted", "refused", "refused", "admitted"])
}, 120_000)
