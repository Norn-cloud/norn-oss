import { expect, test } from "bun:test"
import { installedObjects, recordReads, requireRecordRead } from "../exact/objects.ts"

const pin = JSON.stringify({org:"one",env:"main",user:"reader",role:"member"})
const identity = {user:{id:"reader"},organization:{id:"one",role:"member"},environmentId:"main"}
const order = "orders.Order"
const base = "/api/host/v1/objects/" + order
const document = {objectType:order, id:"r/1", scope:"one/main",version:2,values:{status:"in_review",id:"r/1"}}
const artifact = {kind:"entity",payload:{objectType:{name:order,properties:["id","status"].map(id=>({id,type:{kind:"text"}}))}}}
const definitions = {admitted:true,artifacts:[artifact]}

test("record reads require the original workspace on the first request and after membership or access changes", async () => {
  const calls:string[] = []
  let active:unknown=identity
  let next:unknown=identity
  const send = async (path:string,init:RequestInit) => {
    calls.push(path)
    expect(init).toMatchObject({redirect:"error",cache:"no-store",credentials:"same-origin"})
    if (path === "/api/me") return active ? Response.json(active) : new Response(null,{status:403})
    if (path.startsWith("/api/host/v1/definitions?")) return Response.json(definitions)
    expect(path).toBe(base+"/r%2F1?orgId=one&environmentId=main")
    active = next
    return Response.json(document)
  }
  await expect(installedObjects(send,order,"")).rejects.toThrow("Missing workspace scope")
  expect(calls).toEqual([])
  await expect(installedObjects(send,order,"stale")).rejects.toThrow("Workspace changed")
  expect(calls).toEqual(["/api/me"])
  const page=await installedObjects(send,order,pin,"","r/1")
  expect(page.rows[0]).toMatchObject({id:"r/1",version:2,state:"in_review"})
  for (const change of [null,{...identity,organization:{...identity.organization,role:"viewer"}},
    {...identity,environmentId:"other"},{...identity,user:{id:"other"}}]) {
    active=identity
    next=change
    await expect(installedObjects(send,order,pin,"","r/1")).rejects.toThrow()
  }
  expect(calls.filter(path=>path.startsWith(base))).toHaveLength(5)
})

test("wrong-scope, unreadable and unversioned record details never reach the inspector", async () => {
  for (const change of [{scope:"other/main"},{scope:"one/stage"},{scope:undefined},{version:0},{version:null},
    {withheld:true},{hidden:true},{quarantined:true},{suppressed:true},{masked:"bad"},{id:"another"}]) {
    const send = async(path:string)=>Response.json(path==="/api/me"?identity:path.startsWith(base)?{...document,...change}:definitions)
    await expect(installedObjects(send,order,pin,"","r/1")).rejects.toThrow()
  }
  const denied = async(path:string)=>path=== "/api/me" ? Response.json(identity)
    :path.startsWith(base)?new Response(null,{status:403}):Response.json(definitions)
  await expect(installedObjects(denied,order,pin)).rejects.toThrow()
})

test("a conflicting catalog scope refuses before listing records", async () => {
  for (const catalog of [{...definitions, scope:{orgId:"other"}}, { ...definitions,artifacts:[{artifact,scope:{environmentId:"elsewhere"}}] },
    {...definitions,artifacts:[{artifact:{...artifact,scope:{orgId:"other"}}}]}]) {
    const paths:string[] = []
    const send = async(path:string) => {
      paths.push(path)
      return Response.json(path==="/api/me"?identity:catalog)
    }
    await expect(installedObjects(send,order,pin)).rejects.toThrow("scope")
    expect(paths).toEqual(["/api/me","/api/host/v1/definitions?orgId=one&environmentId=main"])
  }
})

test("the paired API must advertise a compatible record read before dispatch", () => {
  const prefix="/v1/objects/{type}/{id}/"
  const get=(schema:unknown)=>({get:{responses:{"200":{content:{"application/json":{schema}}}}}})
  const supports = recordReads({paths:{[prefix+"links"]:{post:{}},[prefix+"history"]:get({properties:{versions:{}}}),
    [prefix+"lineage"]:get({properties:{fieldProvenance:{}}})}})
  expect(supports).toEqual({links:false,history:false,lineage:false,fieldSources:true})
  const unavailable = recordReads({paths:{}})
  for (const [name,section] of [["objectLinks",""],["evidence","History"],["objectTimeline",""],["fieldLineage","amount"],["evidence","Lineage"]] as const)
    expect(()=>requireRecordRead(unavailable,name,section)).toThrow("Record read unavailable")
  expect(()=>requireRecordRead(supports,"fieldLineage","amount")).not.toThrow()
  expect(()=>requireRecordRead(supports,"evidence","Lineage")).toThrow()
  expect(()=>requireRecordRead(supports,"objects","")).not.toThrow()
  const ref = get({$ref:"#/components/schemas/Links"})
  const links=recordReads({paths:{[prefix+"links"]:ref},components:{schemas:{Links:{properties:{objectType:{},id:{},items:{}}}}}})
  expect(links.links).toBe(true)
  expect(()=>requireRecordRead(links,"objectLinks","")).not.toThrow()
})
