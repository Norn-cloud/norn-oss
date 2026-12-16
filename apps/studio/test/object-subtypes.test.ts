import { expect, test } from "bun:test"
import { installedObjects, projectOntology } from "../exact/objects.ts"

const artifacts = [
  { kind:"entity", name:"demo.Base", artifactId:"base@1", payload:{ objectType:{ name:"demo.Base", properties:[{id:"shared",type:{kind:"text"}}], links:[{id:"target",target:"demo.Target"}] } } },
  { kind:"entity", name:"demo.Target", artifactId:"target@1", payload:{ objectType:{ name:"demo.Target", properties:[{id:"label",type:{kind:"text"}}] } } },
  { kind:"entity", name:"demo.Sub", artifactId:"sub@1", payload:{ objectType:{ name:"demo.Sub", extends:"demo.Base", properties:[{id:"specific",type:{kind:"integer"}}] } } },
  { kind:"entity", name:"demo.SubTwo", artifactId:"sub-two@1", payload:{ objectType:{ name:"demo.SubTwo", extends:"demo.Base", properties:[{id:"other",type:{kind:"text"}}] } } },
  { kind:"entity", name:"demo.Other", artifactId:"other@1", payload:{ objectType:{ name:"demo.Other", properties:[{id:"private",type:{kind:"text"}}] } } },
]

test("ontology includes inherited object properties and links on concrete subtypes", () => {
  const {types} = projectOntology(artifacts)
  const sub = types.find(type => type.id === "demo.Sub")!
  expect(sub.fields.map(field => field.id).sort()).toEqual(["shared", "specific"])
  expect(sub.outgoing.map(link => [link.id, link.targetType])).toEqual([["target", "demo.Target"]])
})

test("concept list accepts only admitted concrete subtypes and renders their effective fields", async () => {
  const paths: string[] = []
  const send = async (path: string) => {
    paths.push(path)
    if (path === "/api/me") return Response.json({user:{id:"reader"},organization:{id:"org_demo",role:"member"},environmentId:"dev"})
    if (path.includes("/definitions?")) return Response.json({admitted:true,artifacts})
    if (path.includes("/objects/demo.Base?")) return Response.json({objectType:"demo.Base",records:[
      {objectType:"demo.Sub",id:"S-1",values:{shared:"inherited",specific:7}},
      {objectType:"demo.SubTwo",id:"S-1",values:{shared:"second",other:"same scoped id"}},
      {objectType:"demo.Other",id:"O-1",values:{private:"must not appear"}},
      {objectType:"demo.Missing",id:"M-1",values:{shared:"unknown type"}},
    ]})
    throw Error("Unexpected request: " + path)
  }
  const page = await installedObjects(send, "demo.Base", "")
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
