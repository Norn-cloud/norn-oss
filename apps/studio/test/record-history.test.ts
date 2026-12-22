import { expect, test } from "bun:test"
import { join } from "node:path"
import { withSignedCell } from "@norn/authoring/testing"
import { nativeCli } from "../scripts/native-cli.ts"
import { workspaceScope } from "../exact/dashboard.ts"
import { recordReads } from "../exact/objects.ts"
import { changeSummary, changeTimeline, recordHistory, reportedField, sourceSummary } from "../exact/record-history.ts"

const orgId = "org_demo", environmentId = "dev", type = "archive.Item"
const actor = {subject:"operator",role:"member",domainRoles:["archivist"]} as const
const me = {user:{id:actor.subject},organization:{id:orgId,role:actor.role},environmentId}
const pin = JSON.stringify(workspaceScope(me))
const record = {
  sourceRecordRef:{system:"instrument",record:"measures/9"},sourceVersion:"7",mappingVersion:"sensor@4",
  fields:{reading:{sourceFields:["mass"],transform:"copy"}},
}

test("discovery requires the field change shape and the read binds the selected version",async () => {
  const spec = Bun.spawnSync([nativeCli(),"openapi"])
  expect(spec.exitCode).toBe(0)
  const api = JSON.parse(spec.stdout.toString())
  expect(recordReads(api)).toMatchObject({changes:true,history:true,lineage:true,fieldSources:true})
  delete api.components.schemas.FieldChanges.properties.changedProperties
  expect(recordReads(api)).toMatchObject({changes:false,history:false,lineage:false,fieldSources:false})
  const row = {version:2,commit:4,logicalTime:1740123000012,definitionsVersion:1,changedProperties:["reading","label"],
    reportedSource:{...record,fields:{label:{sourceFields:["description"],transform:"copy"}}}}
  const older = {...row,version:1,commit:3,reportedSource:record}
  const doc = {objectType:type,id:"a/b",versions:[row,older],truncated:false}
  const load = (body:unknown,after:unknown=me) => {
    let count = 0
    return recordHistory(async (path,init)=>{
      if (path === "/api/me") return Response.json(count++ ? after : me)
      expect(path).toBe("/api/host/v1/objects/archive.Item/a%2Fb/lineage?orgId=org_demo&environmentId=dev")
      expect(new Headers(init.headers).get("x-norn-expected-org")).toBe(orgId)
      expect(new Headers(init.headers).get("x-norn-expected-env")).toBe(environmentId)
      return Response.json(body)
    },type,doc.id,pin,2)
  }
  const both = await load(doc)
  expect(reportedField(both,"label").status).toBe("reported")
  expect(reportedField(both,"other").status).toBe("absent")
  expect(()=>reportedField(both,"field/other")).toThrow("Invalid field")
  expect(sourceSummary(both)).toEqual([
    {id:"reading",value:"No source declared · 21 Feb 2025, 07:30 UTC"},
    {id:"label",value:"Reported · instrument · measures/9 · 7 · Mapping sensor@4 · 21 Feb 2025, 07:30 UTC"},
  ])
  expect(changeTimeline(both).events.map(event=>event.source)).toEqual([
    "Reported for label · instrument · measures/9 · 7","Reported for reading · instrument · measures/9 · 7",
  ])
  expect(reportedField(both,"reading")).toMatchObject({status:"undeclared",source:"",mapping:"",sourceFields:[]})
  for (const invalid of [{...doc,objectType:"archive.Other"},{...doc,id:"other"},{...doc,truncated:"yes"},{...doc,days:[]},{...doc,partial:true},
    {...doc,versions:[older,row]},{...doc,versions:[row,row]},
    {...doc,versions:[{...row,changedProperties:["reading"]},older]},
    {...doc,versions:[{...row,reportedSource:{...record,fields:{reading:{sourceFields:[]}}}},older]},
    {...doc,versions:[{...row,version:3},older]}])
    await expect(load(invalid)).rejects.toThrow()
  await expect(load(doc,{...me,environmentId:"other"})).rejects.toThrow("Workspace changed")
})

test("history accepts any descending list up to the open version",async () => {
  const entry = (version:number,changedProperties=["label"]) =>
    ({version,commit:version*3,logicalTime:Date.parse("2026-12-01T09:00:00Z")+version*60_000,definitionsVersion:1,changedProperties,reportedSource:null})
  const load = (body:object,version:number) => recordHistory(async path =>
    Response.json(path === "/api/me" ? me : {objectType:type,id:"a",versions:[],truncated:false,...body}),type,"a",pin,version)
  const spaced = await load({versions:[entry(9),entry(6),entry(2,["reading"])]},9)
  expect(changeSummary(spaced)).toEqual([
    {id:"1 Dec 2026, 09:09 UTC · Commit 27",value:"label"},
    {id:"1 Dec 2026, 09:06 UTC · Commit 18",value:"label"},
    {id:"1 Dec 2026, 09:02 UTC · Commit 6",value:"reading"},
  ])
  expect(changeTimeline(spaced).truncated).toBe(false)
  expect(JSON.stringify([changeSummary(spaced),sourceSummary(spaced),reportedField(spaced,"label")])).not.toContain("Version")
  const short = await load({versions:[entry(3)],truncated:true},40)
  expect(changeSummary(short).at(-1)).toEqual({id:"History",value:"Older changes may exist."})
  expect(reportedField(short,"reading").status).toBe("earlier")
  expect(await load({},7)).toEqual({versions:[],truncated:false})
  const full = Array.from({length:33},(_,index)=>entry(40-index))
  expect((await load({versions:full.slice(1)},40)).versions).toHaveLength(32)
  for (const versions of [full,[entry(41)],[entry(4),entry(4)],[entry(4),entry(5)],[entry(0)]])
    await expect(load({versions},40)).rejects.toThrow()
})

test("a source this reader can't see is not called undeclared",async () => {
  const entry = (version:number,body:object) => ({version,commit:version,logicalTime:Date.parse("2026-12-01T09:00:00Z"),definitionsVersion:1,changedProperties:["reading"],reportedSource:null,...body})
  const load = (versions:unknown[]) => recordHistory(async path =>
    Response.json(path === "/api/me" ? me : {objectType:type,id:"a",versions,truncated:false}),type,"a",pin,2)
  const doc = await load([entry(2,{reportedSourceHidden:true}),entry(1,{reportedSourceHidden:false,reportedSource:record})])
  expect(reportedField(doc,"reading")).toMatchObject({status:"hidden",source:"",mapping:"",sourceFields:[]})
  expect(sourceSummary(doc)).toEqual([{id:"reading",value:"A source was reported, but you can’t see it · 1 Dec 2026, 09:00 UTC"}])
  expect(changeTimeline(doc).events.map(event=>event.source)).toEqual(["A source was reported, but you can’t see it","Reported for reading · instrument · measures/9 · 7"])
  for (const body of [{},{reportedSourceHidden:false}]) expect(reportedField(await load([entry(2,body)]),"reading").status).toBe("undeclared")
  for (const body of [{reportedSourceHidden:"yes"},{reportedSourceHidden:true,reportedSource:record}]) await expect(load([entry(2,body)])).rejects.toThrow()
})

test("history by day lists days and fields without values",async () => {
  const day = (value:unknown,changedProperties=["label"]) => ({day:value,changedProperties,withheldProperties:["reading"]})
  const load = (days:unknown[],body={}) => recordHistory(async path => Response.json(path === "/api/me" ? me :
    {objectType:type,id:"a",partial:true,versions:[],days,truncated:true,...body}),type,"a",pin,5)
  const doc = await load([day("2026-12-03"),day("2026-11-30",["name"])])
  expect(changeSummary(doc)).toEqual([{id:"2026-12-03",value:"label"},{id:"2026-11-30",value:"name"},
    {id:"History",value:"Older changes may exist."}])
  expect(JSON.stringify(changeTimeline(doc))).not.toContain("reading")
  expect(reportedField(doc,"label")).toMatchObject({status:"undeclared",recordedAt:"3 Dec 2026"})
  const empty = await load([],{truncated:false})
  expect(changeSummary(empty)).toEqual([{id:"History",value:"No changes to show."}])
  expect(changeTimeline(empty)).toEqual({events:[],truncated:false})
  for (const days of [[day(20574)],[day("2026-02-30")],[day("2026-12-01"),day("2026-12-02")],[day("2026-12-01"),day("2026-12-01")],
    Array.from({length:33},(_,index)=>day(new Date(1.7e12-index*86_400_000).toISOString().slice(0,10))),
    [{day:"2026-12-01",changedProperties:["label"]}]])
    await expect(load(days)).rejects.toThrow()
  await expect(load([day("2026-12-03")],{versions:[{version:1}]})).rejects.toThrow()
})

test("invalid history selections fail before looking up a workspace",async () => {
  for (const input of [[type,"a","",1],[type,".",pin,1],[type,"..",pin,1],["archive/Item","a",pin,1],
    [type,"a",pin,0],[type,"a",pin,1.1],[type,"a",pin,Number.MAX_SAFE_INTEGER+1]] as const) {
    const [entity,id,scope,version] = input
    await expect(recordHistory(async ()=>{throw Error("unexpected request")},entity,id,scope,version))
      .rejects.toThrow("Invalid history selection")
  }
})

test("signed history keeps only the last change of each field through truncation and restart",async () => {
  await withSignedCell({project:join(import.meta.dir,"fixtures"),source:"history.norn.ts",orgId,environmentId},async cell=>{
    const author = cell.transport(actor)
    const send = (granted:boolean) => async (path:string,init:RequestInit) => {
      if (path==="/api/me") return Response.json(me)
      const route = new URL(path.replace(/^\/api\/host/,""),cell.baseUrl)
      if (route.origin !== cell.baseUrl || !path.startsWith("/api/host/") || route.searchParams.has("version"))
        throw Error("Unexpected native endpoint")
      const authorization = cell.authorization(granted ? actor : {...actor,domainRoles:[]})
      return fetch(route,{...init,headers:{authorization},redirect:"error"})
    }
    const read = (id:string,version:number) => recordHistory(send(true),type,id,pin,version)
    const create = (item:string) => ({ids:{item},input:{id:item,norn_source_mapping:JSON.stringify(record)}})
    const open = async (item:string) => {
      const result = await author.submit("archive.register",create(item),{idempotencyKey:"register-"+item})
      expect(result).toMatchObject({ok:true})
      if (!result.ok) throw Error("Missing admission")
      return result.receiptHash
    }
    await open("edited")
    expect(reportedField(await read("edited",1),"reading")).toMatchObject({
      status:"reported",source:"instrument · measures/9 · 7",mapping:"sensor@4",observedAt:"",sourceFields:["mass"],
    })
    expect(await author.submit("archive.revise",{ids:{item:"edited"},input:{reading:43}},{idempotencyKey:"revise"}))
      .toMatchObject({ok:true})
    await expect(read("edited",1)).rejects.toThrow("history changed")
    const updated = await read("edited",2)
    expect(reportedField(updated,"reading")).toMatchObject({status:"undeclared",source:"",mapping:""})
    expect(changeTimeline(updated).events.map(event=>event.version)).toEqual([2,1])
    expect(changeTimeline(updated).events[1]?.source).toContain("measures/9")
    await expect(recordHistory(send(false),type,"edited",pin,2)).rejects.toThrow()
    const receipt = await open("preserved")
    for (let version=2;version<=33;version++) {
      expect(await author.submit("archive.rename",{ids:{item:"preserved"},input:{label:"Name "+version}},
        {idempotencyKey:"rename-"+version})).toMatchObject({ok:true})
      if (version===2 || version===32) {
        const current = await read("preserved",version)
        expect(reportedField(current,"reading").status).toBe("reported")
        expect(reportedField(current,"reading").recordedAt).toMatch(/^\d+ \w+ \d{4}, \d\d:\d\d UTC · Commit \d+$/)
        expect(reportedField(current,"label").status).toBe("undeclared")
      }
    }
    const limited = await read("preserved",33)
    expect(limited.versions).toHaveLength(32)
    expect(limited.truncated).toBe(true)
    expect(changeSummary(limited).at(-1)?.value).toBe("Older changes may exist.")
    expect(reportedField(limited,"reading")).toMatchObject({status:"earlier",source:"",recordedAt:""})
    expect(sourceSummary(limited).at(-1)?.value).toBe("Older changes may exist.")
    expect(await author.submit("archive.rename",{ids:{item:"preserved"},input:{label:"Name 34"}},
      {idempotencyKey:"rename-34"})).toMatchObject({ok:true})
    await expect(read("preserved",33)).rejects.toThrow()
    const advanced = await read("preserved",34)
    expect(reportedField(advanced,"reading").status).toBe("earlier")
    await cell.restart()
    expect(await cell.transport(actor).submit("archive.register",create("preserved"),{idempotencyKey:"register-preserved"}))
      .toMatchObject({ok:true,receiptHash:receipt})
    expect(await read("preserved",34)).toEqual(advanced)
    expect(await read("edited",2)).toEqual(updated)
  })
},{timeout:30000})
