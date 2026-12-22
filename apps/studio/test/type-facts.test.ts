import { expect, test } from "bun:test"
import { projectOntology, installedOntology } from "../exact/objects.ts"
import { exploreOntology } from "../exact/ontology.ts"
import { uiLimits } from "../exact/cardinality.ts"
import { typeFacts } from "../exact/type-facts.ts"

const text = { kind: "text", maxBytes: 64 }
const type = "shop.Refund"
const role = (...anyOf: string[]) => ({ role: { anyOf } })
const apart = { resource: { name: "requested_by", op: "ne", value: { principalAttribute: "subject_id" } } }
const branch = { resource: { name: "branch", op: "in", value: { principalAttribute: "branches" } } }
const rule = (actions: string[], ...allOf: object[]) => ({ ruleId: actions[0], actions, resourceType: type, allOf, scope: { dimensions: ["org"] } })
const rules = [
  rule(["norn.read"], role("cashier"), branch), rule(["norn.read"], role("manager")),
  rule(["shop.request_refund"], role("cashier"), branch), rule(["shop.approve_refund"], role("manager"), apart),
]
const action = (id: string, mode: string, refusals: object[] = []) => ({ kind: "action", payload: { actionId: id, extensions: { "norn.v2/1.0.0": {
  refusals, action: { access: "shop.access", contract: { actionId: id, bindings: [{ name: "refund", mode, objectType: type }] } } } } } })
const entity = { kind: "entity", payload: {
  objectType: { name: type, invariants: [{ id: "within_order_total" }],
    properties: [{ id: "email", type: text }, { id: "iban", type: text, markings: ["shop.bank_details"] }, { id: "requested_by", type: text }],
    lifecycles: [{ property: "status", initial: ["requested"], terminal: ["approved"],
      transitions: [{ id: "shop.approve_refund", from: ["requested"], to: "approved" }] }] },
  extensions: { "norn.v2/1.0.0": { object: { name: type, properties: { email: { type: text }, iban: { type: text, markings: ["shop.bank_details"] }, requested_by: { type: text } } } } },
} }
const actions = [action("shop.request_refund", "produce"), action("shop.approve_refund", "consume", [{ code: "shop.already_decided", message: "" }, { code: "shop.too_late", message: "The refund is too old." }]),
  action("shop.print_refund", "pin")]
const installed = (policy: object = { rules }) => [entity, ...actions, { kind: "policy", payload: { policyId: "shop.access", ...policy } }]

test("a type shows the roles, stages, moves and rules its installed definitions declare", () => {
  expect(typeFacts(installed()).get(type)).toEqual({
    roles: [
      { id: "cashier", label: "Cashier", reads: "some", actions: "", limited: "Request refund" },
      { id: "manager", label: "Manager", reads: "all", actions: "Approve refund", limited: "" },
    ],
    stages: [{ id: "requested", label: "Requested", step: "first" }, { id: "approved", label: "Approved", step: "last" }],
    moves: [{ id: "0:shop.approve_refund", label: "Approve refund", from: "Requested", to: "Approved", roles: "Manager" }],
    rules: [
      { id: "within_order_total", action: "", label: "Within order total", person: "" },
      { id: "shop.approve_refund:requested_by", action: "Approve refund", label: "", person: "Requested by" },
      { id: "shop.approve_refund:shop.already_decided", action: "Approve refund", label: "Already decided", person: "" },
      { id: "shop.approve_refund:shop.too_late", action: "Approve refund", label: "The refund is too old.", person: "" },
    ],
  })
})

test("a stage change named by its short action id finds the action and the people who may do it", () => {
  const short = structuredClone(entity)
  short.payload.objectType.lifecycles[0]!.transitions[0]!.id = "approve_refund"
  const facts = typeFacts([short, ...actions, { kind: "policy", payload: { policyId: "shop.access", rules: [...rules, rule(["shop.approve_refund"], role("norn.timer"))] } }]).get(type)
  expect(facts?.moves).toEqual([{ id: "0:approve_refund", label: "Approve refund", from: "Requested", to: "Approved", roles: "Manager, Timers" }])
  expect(facts?.roles.map(item => item.label)).toEqual(["Cashier", "Manager", "Timers"])
})

test("a policy that cannot be told in full shows no roles instead of a partial list", () => {
  for (const policy of [{ rules, genericRules: [{ ruleId: "all" }] }, { rules: [...rules, rule(["norn.read"])] }, { rules: [...rules, rule(["norn.read"], role("a"), role("b"))] }])
    expect(typeFacts(installed(policy)).get(type)).toMatchObject({ roles: [], moves: [{ roles: "" }], stages: [{ id: "requested" }, { id: "approved" }] })
})

test("only a declared marking is shown, never one guessed from a field name", () => {
  const [item] = exploreOntology(projectOntology([entity]).types, uiLimits()).items
  expect(Object.fromEntries(item!.fields.map(field => [field.id, field.marking]))).toEqual({ email: "", iban: "Bank details", requested_by: "" })
  expect(item!.facts).toEqual({ roles: [], stages: [], moves: [], rules: [] })
})

test("the signed-in catalog carries the facts to the page", async () => {
  const me = { user: { id: "reader" }, organization: { id: "shop", role: "member" }, environmentId: "dev" }
  const artifacts = installed().map(artifact => ({ lifecycle: "admitted", scope: { orgId: "shop", environmentId: "dev" }, ...artifact }))
  const catalog = await installedOntology(async path => Response.json(path === "/api/me" ? me :
    { version: 1, receiptSha256: "a".repeat(64), admitted: true, artifacts }), JSON.stringify({ org: "shop", env: "dev", user: "reader", role: "member" }))
  expect(exploreOntology(catalog.types, uiLimits()).items[0]!.facts).toEqual(typeFacts(artifacts).get(type)!)
})
