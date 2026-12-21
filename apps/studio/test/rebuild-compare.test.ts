import assert from "node:assert/strict"
import { expect, test } from "bun:test"
import { publicTarget, score } from "../scripts/check-studio-rebuild.ts"
import type { Kind } from "../scripts/rebuild/controls.ts"
import { extension, inventory } from "../scripts/rebuild/describe.ts"
import { compareArtifacts } from "../scripts/rebuild/compare.ts"

const model = [
  { artifactId: "demo.Order", irVersion: "2", kind: "entity", version: 1, payload: { fields: [{ id: "amount", type: { kind: "decimal", scale: 2 } }], keys: ["id"] }, provenance: { sourcePath: "/one/model.ts" } },
  { artifactId: "demo.approve", irVersion: "2", kind: "action", version: 1, payload: { dependencies: ["demo.Order"], bindings: [{ property: "status", value: "approved" }], policy: { role: "manager" } } },
] satisfies [unknown,unknown]

test("compiled artifact set compares equal to itself and ignores provenance source paths", () => {
  expect(compareArtifacts(model, model).equal).toBe(true)
  const moved = structuredClone(model)
  moved[0]!.provenance!.sourcePath = "/another/checkout/model.ts"
  expect(compareArtifacts(model, moved).equal).toBe(true)
  const semanticPath = structuredClone(model)
  Object.assign(semanticPath[0]!.payload, { provenance:{ sourcePath: "/meaningful" } })
  expect(compareArtifacts(model, semanticPath).changed).toHaveLength(1)
})

test("every single semantic mutation is reported as a changed definition", () => {
  const mutations: ((copy: typeof model) => void)[] = [
    copy => { copy[0]!.payload.fields[0]!.type.scale = 3 },
    copy => { copy[0]!.payload.keys[0] = "orderId" },
    copy => { copy[1]!.payload.dependencies[0] = "demo.Invoice" },
    copy => { copy[1]!.payload.bindings[0]!.value = "rejected" },
    copy => { copy[1]!.payload.policy.role = "auditor" },
  ]
  for (const mutate of mutations) {
    const changed = structuredClone(model)
    mutate(changed)
    const result = compareArtifacts(model, changed)
    expect(result.equal).toBe(false)
    expect(result.changed).toHaveLength(1)
    expect(result.changed[0]?.id).toBe(changed[0]!.payload.fields[0]!.type.scale === 3 || changed[0]!.payload.keys[0] === "orderId" ? "demo.Order" : "demo.approve")
  }
})

test("differences retain kind and distinguish absent and additional definitions", () => {
  const result = compareArtifacts(model, [model[1], { artifactId: "demo.Note", irVersion: "2", kind: "entity", payload: {} }])
  expect(result.missing.map(item => [item.kind, item.id])).toEqual([["entity", "demo.Order"]])
  expect(result.extra.map(item => [item.kind, item.id])).toEqual([["entity", "demo.Note"]])
})

test("test scope is preserved unless an explicit equivalent pair is provided", () => {
  const left = [{ artifactId: "demo.test", irVersion: "1", kind: "scenario", testScope: { orgId: "a", environmentId: "x", workspace: "one" } }]
  const right = [{ artifactId: "demo.test", irVersion: "1", kind: "scenario", testScope: { orgId: "b", environmentId: "y", workspace: "two" } }]
  expect(compareArtifacts(left, right).equal).toBe(false)
  expect(compareArtifacts(left, right, { equivalentTestScope: { target: left[0]!.testScope, actual: right[0]!.testScope } }).equal).toBe(true)
  const scopedLeft = [{ artifactId: "demo.scoped", irVersion: "1", kind: "scenario", scope: { orgId: "a", envId: "x" } }]
  const scopedRight = [{ artifactId: "demo.scoped", irVersion: "1", kind: "scenario", scope: { orgId: "b", envId: "y" } }]
  expect(compareArtifacts(scopedLeft, scopedRight, { equivalentTestScope: { target: scopedLeft[0]!.scope, actual: scopedRight[0]!.scope } }).equal).toBe(true)
})

test("every single leaf mutation of generated definition sets is observable",()=>{
  function* mutations(value:unknown):Generator<unknown> {
    if (Array.isArray(value)) {
      if (value.length>1) yield [...value].reverse()
      for (const [i,v] of value.entries()) for (const changed of mutations(v))
        yield value.map((entry,j)=>i===j ? changed : entry)
    } else if (typeof value==="object" && value!==null) {
      for (const [k,v] of Object.entries(value)) for (const changed of mutations(v))
        yield {...value,[k]:changed}
    } else yield typeof value==="number" ? value+1 : typeof value==="boolean" ? !value : String(value)+"!"
  }
  for (let size=1;size<=8;size++) {
    const artifacts=Array.from({length:size},(_,i)=>({
      artifactId:"sample.domain",version:String(i),kind:i%2 ? "action" : "entity",irVersion:"2",
      dependencies:["supplier","order"],payload:{extensions:{views:[{groupBy:["code","vendor"],limit:i+1}]},
        writes:[{binding:"request",rule:{op:"if",args:[true,i,i+1]}}],markings:["note"],policy:{grant:"read"}},
    }))
    expect(compareArtifacts(artifacts,[...structuredClone(artifacts)].reverse()).equal).toBe(true)
    for (const [i,artifact] of artifacts.entries()) for (const changed of mutations(artifact)) {
      const actual=artifacts.map((item,j)=>i===j ? changed : item)
      expect(compareArtifacts(artifacts,actual).equal).toBe(false)
    }
    expect(()=>compareArtifacts(artifacts,artifacts.concat(artifacts))).toThrow(/duplicate/)
  }
})

const fixture=await publicTarget()
const target=inventory(fixture.expected,fixture.scenarios)

function measure({expected,scenarios}:typeof fixture,saved=true) {
  const attempts=target.brief.map(construct=>({construct,saved,gap:"",file:""}))
  return score(attempts,target,inventory(expected,scenarios))
}

const mutations:Record<Kind,[string,string,string|number|boolean]>={
  object:["Supplier.entity","object/version","2.0.0"],
  field:["Supplier.entity","object/properties/code/type/maxBytes",63],
  key:["Supplier.entity","object/unique/0/0","id"],
  numbering:["DeliveryWindow.entity","object/namingSeries/pad",6],
  link:["PurchaseRequest.entity","object/links/supplier/cardinality/required",false],
  action:["supplier_create.action","payload/idempotent",true],
  binding:["request_create.action","action/contract/bindings/1/mode","pin"],
  write:["supplier_create.action","action/writes/0/property","reference"],
  guard:["supplier_create.action","action/preconditions/0/rule/program/body/lets/4/op/lhs",1],
  refusal:["requests.policy","refusals/0/category","permission"],
  expression:["request_create.action","action/writes/1/rule/program/body/lets/2/op/rounding","refuse"],
  invariant:["PurchaseRequest.entity","payload/objectType/invariants/0/rule/program/body/lets/2/op/fun","ge"],
  law:["DeliveryWindow.entity","laws/0/program/body/lets/6/op/fun","or"],
  lifecycle:["PurchaseRequest.entity","payload/objectType/lifecycles/0/transitions/0/to","draft"],
  view:["PurchaseRequest.entity","views/0/defaultLimit",9],
  aggregate:["PurchaseRequest.entity","views/0/select/1/value/fun","min"],
  policy:["requests.policy","access/reveal/manager/0","different"],
  grant:["requests.policy","payload/rules/0/allOf/0/role/anyOf/0","visitor"],
  marking:["markings.entity","payload/markings/0/severity","low"],
  observation:["DeliveryNotice.entity","object/properties/tracking/type/maxBytes",48],
  connector:["acknowledge.action","action/commands/0/operation","update"],
  seed:["scenario","steps/1/input/input/code","NEW"],
  scenario:["scenario","steps/0/expect/refusalCode","different"],
}

function change(kind:Kind) {
  const copy=structuredClone(fixture)
  const [id,path,value]=mutations[kind]
  const artifact=copy.expected.find(a=>a.artifactId==="purchasing."+id)
  const keys=path.split("/")
  const leaf=keys.pop()!
  let node:unknown=id==="scenario" ? copy.scenarios[0] : keys[0]==="payload" ? artifact : extension(artifact!)
  for (const key of keys) {
    assert(node && typeof node==="object",path)
    node=Reflect.get(node,key)
  }
  assert(node && typeof node==="object" && Object.hasOwn(node,leaf),path)
  assert.notEqual(Reflect.get(node,leaf),value)
  Reflect.set(node,leaf,value)
  return copy
}

const identical=measure(structuredClone(fixture))
const absent=measure({expected:[],scenarios:[]})
const unsaved=measure(fixture,false)
for (const kind of Object.keys(mutations) as Kind[]) {
  test("saved control requires an identical readback · "+kind,()=>{
    const row=identical.summary[kind]!
    expect(row.total).toBeGreaterThan(0)
    expect(row.created).toBe(row.total)
    expect(absent.summary[kind]!.created).toBe(0)
    expect(unsaved.summary[kind]!.created).toBe(0)
    expect(measure(change(kind)).summary[kind]!.created).toBe(row.total-1)
  })
}

test("unattempted target constructs also require a lookup",()=>{
  const broken={...target,lookup:(c:typeof target.brief[number])=>c.kind==="grant" ? undefined : target.lookup(c)}
  expect(()=>score([],broken,target)).toThrow(/grant/)
})

test("replaying the target cannot supply scenario or seed creation evidence",()=>{
  const report=measure({...fixture,scenarios:[]})
  expect(report.summary.scenario!.created).toBe(0)
  expect(report.summary.seed!.created).toBe(0)
})

test("a saved decimal with matching implicit rounding clears an earlier control gap",()=>{
  const construct=target.brief.find(c=>c.kind==="field" && c.type?.kind==="decimal" && c.type.rounding===undefined)!
  const report=score([{construct,saved:true,gap:"omit decimal rounding",file:""}],target,inventory(structuredClone(fixture.expected)))
  expect(report.created).toBe(1)
  expect(report.first).toBeUndefined()
})
