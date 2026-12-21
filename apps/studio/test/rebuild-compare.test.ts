import { expect, test } from "bun:test"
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
