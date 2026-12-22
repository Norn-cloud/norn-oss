import { test } from "bun:test"
import { deepStrictEqual, ok } from "node:assert/strict"
import { uiLimits } from "../exact/cardinality.ts"
import { installedOntology, projectOntology } from "../exact/objects.ts"
import { exploreOntology } from "../exact/ontology.ts"
import { noFacts, typeFacts } from "../exact/type-facts.ts"
import { Arbitrary, checkProperty, constantFrom, Effect, literals } from "../../../tools/norn-ts/test/property.ts"

const law = <A>(name: string, inputs: Arbitrary.Arbitrary<A>, holds: (value: A) => void | Promise<void>, runs = 300) =>
  test(name, () => Effect.runPromise(checkProperty(name, inputs, value => Effect.promise(async () => holds(value)), { runs })), 60_000)

const text = { kind: "text", maxBytes: 64 }, type = "shop.Refund"
const names: Record<string, string> = { auditor: "Auditor", cashier: "Cashier", manager: "Manager", "norn.timer": "Timers" }
const steps: Record<string, string> = { "shop.request_refund": "Request refund", "shop.approve_refund": "Approve refund" }
const flag = literals([true, false])
const grant = Arbitrary.all({ role: constantFrom(Object.keys(names)), what: constantFrom(["norn.read", "shop.print_refund", ...Object.keys(steps)]), limited: flag, apart: flag })
type Grant = typeof grant extends Arbitrary.Arbitrary<infer A> ? A : never
const grants = Arbitrary.array(grant, { maxLength: 10 })
const role = (...anyOf: string[]) => ({ role: { anyOf } })
const branch = { resource: { name: "branch", op: "in", value: { principalAttribute: "branches" } } }
const other = { resource: { name: "requested_by", op: "ne", value: { principalAttribute: "subject_id" } } }
const permit = (action: string, ...allOf: object[]) => ({ ruleId: action, actions: [action], resourceType: type, allOf, scope: { dimensions: ["org"] } })
const permits = (made: readonly Grant[]) => made.map(item => permit(item.what, role(item.role), ...item.limited ? [branch] : [], ...item.apart ? [other] : []))
const action = (id: string, mode: string, refusals: object[] = []) => ({ kind: "action", payload: { actionId: id, extensions: { "norn.v2/1.0.0": {
  refusals, action: { access: "shop.access", contract: { actionId: id, bindings: [{ name: "refund", mode, objectType: type }] } } } } } })
const entity = (move: string, marked: readonly string[] = []) => {
  const mark = (id: string) => marked.includes(id) ? { markings: ["shop.bank_details"] } : {}
  const keys = ["email", "iban", "requested_by"]
  return { kind: "entity", payload: {
    objectType: { name: type, invariants: [{ id: "within_order_total" }], properties: keys.map(id => ({ id, type: text, ...mark(id) })),
      lifecycles: [{ property: "status", initial: ["requested"], terminal: ["approved"], transitions: [{ id: move, from: ["requested"], to: "approved" }] }] },
    extensions: { "norn.v2/1.0.0": { object: { name: type, properties: Object.fromEntries(keys.map(id => [id, { type: text, ...mark(id) }])) } } } } }
}
const installed = (policy: object, move = "shop.approve_refund") => [entity(move), action("shop.request_refund", "produce"),
  action("shop.approve_refund", "consume", [{ code: "shop.already_decided", message: "" }, { code: "shop.too_late", message: "The refund is too old." }]),
  action("shop.print_refund", "pin"), { kind: "policy", payload: { policyId: "shop.access", ...policy } }]

law("a type shows exactly the roles, moves and separate-person rules its policy grants", Arbitrary.all({ grants, short: flag }), made => {
  const move = made.short ? "approve_refund" : "shop.approve_refund", facts = typeFacts(installed({ rules: permits(made.grants) }, move)).get(type)!
  const held = (id: string, what: string) => made.grants.filter(item => item.role === id && item.what === what)
  const open = (id: string, what: string) => held(id, what).some(item => !item.limited)
  const shown = (id: string, free: boolean) => Object.keys(steps).filter(what => held(id, what).length && open(id, what) === free).map(what => steps[what]!).sort().join(", ")
  const involved = Object.keys(names).filter(id => made.grants.some(item => item.role === id && item.what !== "shop.print_refund"))
  deepStrictEqual(facts.roles, involved.map(id => ({ id, label: names[id]!, reads: held(id, "norn.read").length ? open(id, "norn.read") ? "all" : "some" : "", actions: shown(id, true), limited: shown(id, false) })))
  deepStrictEqual(facts.moves, [{ id: "0:" + move, label: "Approve refund", from: "Requested", to: "Approved", roles: Object.keys(names).filter(id => held(id, "shop.approve_refund").length).map(id => names[id]).join(", ") }])
  deepStrictEqual(facts.stages, [{ id: "requested", label: "Requested", step: "first" }, { id: "approved", label: "Approved", step: "last" }])
  deepStrictEqual(facts.rules.filter(rule => rule.person).map(rule => [rule.action, rule.person]),
    Object.keys(steps).filter(what => made.grants.some(item => item.what === what && item.apart)).map(what => [steps[what], "Requested by"]))
  deepStrictEqual(facts.rules.filter(rule => !rule.person).map(rule => [rule.action, rule.label]),
    [["", "Within order total"], ["Approve refund", "Already decided"], ["Approve refund", "The refund is too old."]])
})

law("a policy that cannot be told in full shows no roles instead of a partial list",
  Arbitrary.all({ grants, how: literals(["generic", "nobody", "both"]), what: constantFrom(["norn.read", "shop.approve_refund"]) }), made => {
    const rules = permits(made.grants)
    const policy = made.how === "generic" ? { rules, genericRules: [{ ruleId: "all" }] } : { rules: [...rules, made.how === "nobody" ? permit(made.what) : permit(made.what, role("cashier"), role("manager"))] }
    const facts = typeFacts(installed(policy)).get(type)!
    deepStrictEqual([facts.roles, facts.moves.map(move => move.roles), facts.stages.length, facts.rules.some(rule => rule.person)], [[], [""], 2, false])
  })

law("only a declared marking is shown, never one guessed from a field name", Arbitrary.array(constantFrom(["email", "iban", "requested_by"]), { maxLength: 3 }), marked => {
  const [item] = exploreOntology(projectOntology([entity("shop.approve_refund", marked)]).types, uiLimits()).items
  deepStrictEqual(Object.fromEntries(item!.fields.map(field => [field.id, field.marking])), Object.fromEntries(["email", "iban", "requested_by"].map(id => [id, marked.includes(id) ? "Bank details" : ""])))
  deepStrictEqual(item!.facts, noFacts)
})

law("the signed-in catalog carries the same facts to the page", grants, async made => {
  const me = { user: { id: "reader" }, organization: { id: "shop", role: "member" }, environmentId: "dev" }
  const artifacts = installed({ rules: permits(made) }).map(artifact => ({ lifecycle: "admitted", scope: { orgId: "shop", environmentId: "dev" }, ...artifact }))
  const catalog = await installedOntology(async path => Response.json(path === "/api/me" ? me : { version: 1, receiptSha256: "a".repeat(64), admitted: true, artifacts }),
    JSON.stringify({ org: "shop", env: "dev", user: "reader", role: "member" }))
  const [item] = exploreOntology(catalog.types, uiLimits()).items
  ok(item!.facts.moves.length)
  deepStrictEqual(item!.facts, typeFacts(artifacts).get(type))
}, 100)
