import { expect, test } from "bun:test"
import { installedObjects, projectOntology } from "../exact/objects.ts"

const artifacts = [
  { kind:"entity", name:"demo.Base", artifactId:"base@1", payload:{ objectType:{ name:"demo.Base", properties:[{id:"shared",type:{kind:"text"}}], links:[{id:"target",target:"demo.Target"}] } } },
  { kind:"entity", name:"demo.Target", artifactId:"target@1", payload:{ objectType:{ name:"demo.Target", properties:[{id:"label",type:{kind:"text"}}] } } },
  { kind:"entity", name:"demo.Sub", artifactId:"sub@1", payload:{ objectType:{ name:"demo.Sub", extends:"demo.Base", properties:[{id:"specific",type:{kind:"integer"}}] } } },
  { kind:"entity", name:"demo.SubTwo", artifactId:"sub-two@1", payload:{ objectType:{ name:"demo.SubTwo", extends:"demo.Base", properties:[{id:"other",type:{kind:"text"}}] } } },
  { kind:"entity", name:"demo.Other", artifactId:"other@1", payload:{ objectType:{ name:"demo.Other", properties:[{id:"private",type:{kind:"text"}}] } } },
  { kind:"entity", name:"demo.Root", artifactId:"root@1", payload:{ interface:{ name:"demo.Root", properties:[{id:"common",type:{kind:"text"}}], links:[{id:"rootTarget",target:"demo.Target"}] } } },
  { kind:"entity", name:"demo.Left", artifactId:"left@1", payload:{ interface:{ name:"demo.Left", extends:"demo.Root", properties:[{id:"left",type:{kind:"text"}}] } } },
  { kind:"entity", name:"demo.Right", artifactId:"right@1", payload:{ interface:{ name:"demo.Right", extends:"demo.Root", properties:[{id:"right",type:{kind:"text"}}] } } },
  { kind:"entity", name:"demo.Diamond", artifactId:"diamond@1", payload:{ objectType:{ name:"demo.Diamond", implements:["demo.Left","demo.Right"] } } },
]

test("ontology includes inherited object properties and links on concrete subtypes", () => {
  const {types} = projectOntology(artifacts)
  const sub = types.find(type => type.id === "demo.Sub")!
  expect(sub.fields.map(field => field.id).sort()).toEqual(["shared", "specific"])
  expect(sub.outgoing.map(link => [link.id, link.targetType])).toEqual([["target", "demo.Target"]])
})

test("diamond interface closure emits each inherited member and interface once", () => {
  const {types} = projectOntology(artifacts)
  const diamond = types.find(type => type.id === "demo.Diamond")!
  expect(diamond.interfaces).toEqual(["demo.Root", "demo.Left", "demo.Right"])
  expect(diamond.fields.filter(field => field.id === "common")).toHaveLength(1)
  expect(diamond.fields.map(field => field.id).sort()).toEqual(["common", "left", "right"])
  expect(diamond.outgoing.filter(link => link.id === "rootTarget")).toHaveLength(1)
})

test("concept list accepts only admitted concrete subtypes and renders their effective fields", async () => {
  const paths: string[] = []
  const send = async (path: string) => {
    paths.push(path)
    if (path === "/api/me") return Response.json({user:{id:"reader"},organization:{id:"org_demo",role:"member"},environmentId:"dev"})
    if (path.includes("/definitions?")) return Response.json({admitted:true,version:1,receiptSha256:"a".repeat(64),artifacts})
    if (path.includes("/objects/demo.Base?")) return Response.json({objectType:"demo.Base",records:[
      {objectType:"demo.Sub",id:"S-1",values:{shared:"inherited",specific:7}},
      {objectType:"demo.SubTwo",id:"S-1",values:{shared:"second",other:"same scoped id"}},
      {objectType:"demo.Other",id:"O-1",values:{private:"must not appear"}},
      {objectType:"demo.Missing",id:"M-1",values:{shared:"unknown type"}},
    ].map(row => ({...row,scope:"org_demo/dev",version:1}))})
    throw Error("Unexpected request: " + path)
  }
  const page = await installedObjects(send, "demo.Base", JSON.stringify({org:"org_demo",env:"dev",user:"reader",role:"member"}))
  expect(paths.some(path => path.includes("/objects/demo.Base?"))).toBe(true)
  expect(page.rows).toHaveLength(2)
  expect(page.rows.map(row => row.key)).toHaveLength(new Set(page.rows.map(row => row.key)).size)
  expect(page.rows.map(row => row.objectType).sort()).toEqual(["demo.Sub", "demo.SubTwo"])
  expect(page.rows[0]).toMatchObject({id:"S-1",objectType:"demo.Sub"})
  expect(page.details[page.rows[0]!.detailIndex]!.tabs[0]!.values).toEqual([
    {id:"shared",value:"inherited"}, {id:"specific",value:"7"},
  ])
  expect(JSON.stringify(page)).not.toContain("must not appear")
})
