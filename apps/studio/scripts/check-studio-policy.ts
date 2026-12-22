import assert from "node:assert/strict"
import type { AppDesign, AppRule, AppStep, ScenarioAction } from "../exact/blueprint.ts"
import { decodeAppDesign } from "../exact/studio-schema.ts"
import { modelRole } from "../exact/blueprint.ts"
import { recordsAdapter } from "../exact/records.ts"
import { runScenario, sampleScenario } from "./studio-scenario.ts"
import { checkModel } from "./model-source.ts"

const sourceOf = (id:string) => "company_"+id.replaceAll("-","_")
const people = [{ id: "alice", roles: ["editor"] }, { id: "bob", roles: ["editor"] }]
function app(id: string, rules: AppRule[] = [], steps: AppStep[] = []): AppDesign {
  return {
    id, source:sourceOf(id), name:"Policy check", bindings:{editor:"duty_editor"}, title: "Policy check", space: "work", accent: "indigo", size: 12, kind: "records",
    model: {
      fields: [
        { key: "name", label: "Name", kind: "text", required: true },
        { key: "amount", label: "Amount", kind: "int", required: false },
        { key: "active", label: "Active", kind: "bool", required: false },
      ],
      roles: [{ key: "editor", label: "Editor", create: true, edit: true }],
      rules, initial: "draft", steps,
    },
    pipeline: null, destinations: {},
  }
}
const step: AppStep = { key: "submit", label: "Submit", from: "draft", to: "pending", role: "editor", independent: false }
const create = (user = "alice", amount = "0", active = "false"): ScenarioAction => ({
  action: "create", user, expect: "ok", values: { reference: "r1", name: "Initial", amount, active },
})
const edit = (user: string, previous: string, name: string, amount = "0", active = "false", expect = "ok"): ScenarioAction => ({
  action: "edit", user, expect, values: { previous, name, amount, active },
})
const code = (id: string, rule: string) => `${sourceOf(id)}.${rule}`
function rejects(design: AppDesign, pattern: RegExp) {
  assert.throws(() => checkModel(decodeAppDesign(design)), pattern)
}
const invalidBase = app("policy-invalid")
rejects({ ...invalidBase, model: { ...invalidBase.model, rules: [{ key: "bad", label: "Bad field", on: "edit", field: "missing", operator: "eq", value: "x" }] } }, /choose a field/)
rejects({ ...invalidBase, model: { ...invalidBase.model, rules: [{ kind: "different_creator", key: "bad", label: "Bad scope", on: "all", field: "", operator: "present", value: "" }] } }, /independent review applies only/)
rejects({ ...invalidBase, model: { ...invalidBase.model, steps: [{ ...step, when: Array.from({ length: 7 }, () => ({ field: "name", operator: "present", value: "" })) }] } }, /no more than 6 routing conditions/)
rejects({ ...invalidBase, model: { ...invalidBase.model, steps: [{ ...step, key: "all" }] } }, /action name is reserved/)
rejects({ ...invalidBase, model: { ...invalidBase.model, steps: [{ ...step, key: "permissions" }] } }, /action name is reserved/)
rejects({ ...invalidBase, model: { ...invalidBase.model, rules: [{ key: "many", label: "Many", on: "edit", field: "name", operator: "present", value: "", conditions: Array.from({ length: 8 }, () => ({ field: "name", operator: "present", value: "" })) }] } }, /no more than 7 additional conditions/)

for (const field of ["amount","active"]) {
  const predicate = {field,operator:"present" as const,value:""}
  rejects(app("policy-absent",[{...predicate,key:"missing",label:"Missing data",on:"all"}]),/Has a value is for text/)
  rejects(app("policy-absent",[],[{...step,when:[predicate]}]),/Has a value is for text/)
}
const zeroId = "policy-zero"
const zero = app(zeroId,[{key:"zero",label:"Start at zero and inactive",on:"create",field:"amount",operator:"eq",value:"0",
  conditions:[{field:"active",operator:"eq",value:"false"}]}])
const rejected = code(zeroId,"zero")
const zeroCases = [{...create("alice","1"),expect:rejected},{...create("alice","0","true"),expect:rejected},create()]
assert.equal(runScenario(zero,zeroCases,people).length,zeroCases.length)

const allId = "policy-all"
const all = app(allId, [{ key: "safe", label: "Safe edit", on: "edit", field: "name", operator: "ne", value: "blocked", combine: "all", conditions: [{ field: "amount", operator: "ge", value: "10" }] }])
const allCases = [create(), edit("bob", "1", "Available", "10"), edit("bob", "2", "Available", "9", "false", code(allId, "safe"))]
assert.equal(runScenario(all, allCases, people).length, allCases.length)

const anyId = "policy-any"
const any = app(anyId, [{ key: "safe", label: "Safe edit", on: "edit", field: "name", operator: "eq", value: "Gold", combine: "any", conditions: [{ field: "amount", operator: "gt", value: "9" }] }])
const anyCases = [create(), edit("bob", "1", "Ordinary", "10"), edit("bob", "2", "Ordinary", "0", "false", code(anyId, "safe"))]
assert.equal(runScenario(any, anyCases, people).length, anyCases.length)
const disjunctionSample = app("policy-any-sample", [{ key: "safe", label: "Name allowed", on: "edit", field: "name", operator: "eq", value: "Gold", combine: "any", conditions: [{ field: "name", operator: "eq", value: "Silver" }] }])
assert.equal(sampleScenario(disjunctionSample, people).length, 2)

const whenId = "policy-when"
const whenApp = app(whenId, [{ key: "guarded", label: "Guarded", on: "edit", field: "name", operator: "ne", value: "blocked", when: [{ field: "active", operator: "eq", value: "true" }] }])
const whenCases = [create(), edit("bob", "1", "blocked", "0", "false"), edit("bob", "2", "blocked", "0", "true", code(whenId, "guarded"))]
assert.equal(runScenario(whenApp, whenCases, people).length, whenCases.length)

for (const kind of ["different_creator", "different_updater", "different_both"] as const) {
  const id = `policy-${kind.replaceAll("_", "-")}`
  const special = app(id, [{ kind, key: "review", label: "Different reviewer", on: "edit", field: "", operator: "present", value: "" }])
  const cases = kind === "different_updater"
    ? [create(), edit("bob", "1", "Updated"), edit("bob", "2", "Second", "0", "false", code(id, "review"))]
    : [create(), edit("alice", "1", "Same actor", "0", "false", code(id, "review"))]
  assert.equal(runScenario(special, cases, people).length, cases.length)
}


const namedStep: AppStep = { key: "review", label: "Review", from: "draft", to: "reviewed", role: "editor", independent: false }
const namedRuleApp = (id: string) => app(id, [{ kind: "different_creator", key: "different_creator", label: "Different creator", on: "review", field: "", operator: "present", value: "" }], [namedStep])
const namedPass = namedRuleApp("policy-named-pass")
const namedPassCases = [create("alice"), { action: "review", user: "bob", expect: "ok", values: { previous: "1" } }]
assert.equal(runScenario(namedPass, namedPassCases, people).length, namedPassCases.length)
const namedRefuse = namedRuleApp("policy-named-refuse")
const namedRefuseCases = [create("alice"), { action: "review", user: "alice", expect: code("policy-named-refuse", "different_creator"), values: { previous: "1" } }]
assert.equal(runScenario(namedRefuse, namedRefuseCases, people).length, namedRefuseCases.length)

async function projected(design: AppDesign, actor: string, amount: number, stage = "draft", roles = ["editor"]) {
  const rows = await recordsAdapter(design).load({
    actor:"user:" + actor,roles:roles.map(role => modelRole(design,role)),practice:false,
    read:async () => [{id:"r1",version:2,state:"draft",values:{name:"Initial",amount,stage,active:false,
      created_by:"user:alice",updated_by:"user:bob",revision:2}}],
  })
  return rows.rows[0]!
}
const directory = app("suppliers")
directory.model.initial="active"
const supplier=await projected(directory,"alice",1,"active")
assert.equal(supplier.attention,false)
assert.equal(supplier.owner,"")
assert.equal(supplier.reason,"")
assert.deepEqual(supplier.offers.map(offer => [offer.id,offer.optional]),[["edit-record",true]])
assert(!supplier.highlights?.some(field=>field.id==="stage"))
const optionalId = "policy-optional"
const optional = app(optionalId,[],[{...step,task:false}])
checkModel(optional)
rejects(app("bad-task",[],[{...step,task:"false" as unknown as boolean}]),/Expected boolean/i)
const optionalRow = await projected(optional,"alice",1)
const optionalEdit = optionalRow.offers.find(offer => offer.id === "edit-record")
const optionalStep = optionalRow.offers.find(offer => offer.id === "submit")
assert.equal(optionalEdit?.optional,true,"edits remain available on a record without creating inbox work when steps exist")
assert.equal(optionalStep?.optional,true,"optional steps stay available on the record")
assert.equal(optionalRow.attention,false)
assert.equal(optionalRow.owner,"")
assert.equal(optionalRow.tone,"indigo")
assert.equal(optionalRow.reason,"Optional actions are available.")
const requiredAndOptional = app("policy-mixed",[],[{...step},{...step,key:"edit_later",label:"Edit later",from:"draft",to:"reviewed",task:false}])
const mixedRow = await projected(requiredAndOptional,"alice",1)
assert.equal(mixedRow.attention,true,"required work remains in My work when optional actions also exist")
assert.equal(mixedRow.reason,"Submit")
const dual = app("two-duties",[],[step,{...step,key:"request_changes",role:"reviewer",label:"Request changes",to:"changes"}])
dual.bindings.reviewer="duty_reviewer"
dual.model.roles.push({key:"reviewer",label:"Reviewer",create:false,edit:false})
checkModel(dual)
const both = await projected(dual,"alice",1,"draft",["editor","reviewer"])
assert.equal(both.owner,"Editor / Reviewer")
assert(both.offers.find(offer=>offer.id==="request_changes")?.consequence.includes("Reviewer role"))
assert.equal((await projected(dual,"alice",1)).owner,"Editor")
dual.model.steps[1]!.task=false
assert.equal((await projected(dual,"alice",1,"draft",["editor","reviewer"])).owner,"Editor")
assert(mixedRow.offers.some(o=>o.id==="submit" && !o.optional))
assert(mixedRow.offers.some(o=>o.id==="edit_later" && o.optional))
assert.equal((await projected(optional,"alice",1,"pending")).reason,"Workflow complete.")
const pendingOptional = app("policy-optional-pending",[],[step,{...step,key:"close",label:"Complete",from:"pending",to:"approved",role:"reviewer",task:false}])
pendingOptional.bindings.reviewer="duty_reviewer"
pendingOptional.model.roles.push({key:"reviewer",label:"Reviewer",create:false,edit:false})
checkModel(pendingOptional)
const completed = await projected(pendingOptional,"alice",1,"pending")
assert.equal(completed.attention,false)
assert.equal(completed.offers.length,0)
assert.equal(completed.reason,"Optional actions may be available to another person.")
const blockedOptional = app("policy-optional-blocked",[{kind:"different_creator",key:"different_creator",label:"Different creator",on:"submit",field:"",operator:"present",value:""}], [{...step,task:false}])
const blockedOptionalRow = await projected(blockedOptional,"alice",1)
assert.equal(blockedOptionalRow.attention,false,"a blocked optional action does not become urgent work")
assert(blockedOptionalRow.offers.some(offer => offer.id === "edit-record" && offer.optional))
assert(!blockedOptionalRow.offers.some(offer => offer.id === "submit"))
assert.equal(blockedOptionalRow.reason,"Optional actions are available.")
const inbox = structuredClone(namedRuleApp("policy-inbox"))
inbox.model.steps[0]!.from = "pending"
inbox.model.steps.push(step)
const own = await projected(namedRefuse,"alice",1)
assert(!own.offers.some(o => o.id === "review"))
assert((await projected(namedPass,"bob",1)).offers.some(o => o.id === "review"))
const guarded = namedRuleApp("policy-guarded")
guarded.model.rules[0]!.when = [{field:"amount",operator:"gt",value:"0"}]
assert(!(await projected(guarded,"alice",1)).offers.some(o => o.id === "review"))
assert((await projected(guarded,"alice",0)).offers.some(o => o.id === "review"))
guarded.model.rules[0]!.kind = "different_updater"
assert((await projected(guarded,"alice",1)).offers.some(o => o.id === "review"))
assert(!(await projected(guarded,"bob",1)).offers.some(o => o.id === "review"))
inbox.model.rules[0]!.on = "submit"
inbox.model.rules.push({...inbox.model.rules[0]!,key:"edit_separate",on:"edit"})
const waiting = await projected(inbox,"alice",2)
assert.equal(waiting.reason,"Different creator")
assert(!waiting.attention && !waiting.offers.length)

const routeId = "policy-route"
const routeApp = app(routeId, [], [{ ...step, when: [{ field: "amount", operator: "gt", value: "0" }] }])
const routeCases = [create("alice", "0"), { action: "submit", user: "alice", expect: code(routeId, "route_condition"), values: { previous: "1" } }]
assert.equal(runScenario(routeApp, routeCases, people).length, routeCases.length)
const openRoute = app("policy-route-open", [], [{ ...step, when: [{ field: "amount", operator: "gt", value: "0" }] }])
const openCases = [create("alice", "1"), { action: "submit", user: "alice", expect: "ok", values: { previous: "1" } }]
assert.equal(runScenario(openRoute, openCases, people).length, openCases.length)
process.stdout.write("Native policy checks passed: all/any conditions, guarded rules, creator/updater independence, and guarded routes.\n")
