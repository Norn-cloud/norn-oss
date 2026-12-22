import { afterEach, expect, test } from "bun:test"
import { cashCount } from "../exact/cash-count.ts"
import { hideProtected, workSession, type Send } from "../exact/work-session.ts"
import { loadQueue, showProtected } from "../exact/work-actions.ts"
import { recordPage, recordsAdapter } from "../exact/records.ts"
import { projectOf, resolveApps } from "../scripts/studio-ontology.ts"
import { makeDesign } from "../scripts/studio-project.ts"
import { selectedVersion, versionedReveal } from "../scripts/work-reveals.ts"

const endpoint = "/v1/objects/{type}/{id}/reveal"
const adapters = [cashCount]
const page = {id:"cash-count", title:"Cash count", source:"treasury.CashAccount", definition:"a".repeat(64), size:12,
  accent:"indigo", bindings:[{action:"treasury.reconcile_count",scope:"record",after:"record",roles:["supervisor"],
    ids:["account","count","review","variance"],inputs:[]}]}
const me = {user:{id:"reviewer"},principal:"user:reviewer",organization:{id:"company"},roles:["supervisor"],environmentId:"sample",
  practice:false,revision:"1",sessionPin:"current",operations:true,operationPages:[page]}

afterEach(hideProtected)

test("only the installed POST schema can enable protected reads", () => {
  const api = (schema:unknown, definition?:unknown) => ({
    paths:{[endpoint]:{post:{requestBody:{content:{"application/json":{schema}}}}}},
    components:{schemas:{Disclosure:definition}},
  })
  const version = {type:"integer", minimum:1}
  const fields = {property:{type:"string"},idempotencyKey:{type:"string"}}
  const schema = {properties:{...fields,expectedVersion:version}}
  expect(versionedReveal(api(schema))).toBe(true)
  expect(versionedReveal(api({$ref:"#/components/schemas/Disclosure"},schema))).toBe(true)
  for (const spec of [null, {}, api({properties:fields}), api({properties:{expectedVersion:version}}),
    api({$ref:"#/components/schemas/Unknown"},schema),api({$ref:"/external"},schema),
    ...[null,{}, {type:"string"}, {type:"integer"}, {type:"integer",minimum:0}].map(expectedVersion =>
      api({properties:{...fields,expectedVersion}}))]) expect(versionedReveal(spec)).toBe(false)
})

test("a body pin is mandatory even with a valid header and must agree with the exact selected version", () => {
  const read = (body:string, header?:string) => selectedVersion(new Headers(header === undefined ? {} : {"if-match":header}),
    new TextEncoder().encode(body))
  const valid = '{"property":"counted_amount","expectedVersion":4}'
  expect(read(valid)).toBe(4)
  expect(read(valid,'"4"')).toBe(4)
  for (const header of ['"3"', 'W/"4"', '4', '*', '"04"', '"4", "4"', '', '"4.0"'])
    expect(read(valid,header)).toBeUndefined()
  for (const body of ["", "{}", "[]", "null", '{"expectedVersion":1,"expectedVersion":4}',
    '{"x":{"expectedVersion":4}}', ...["0","-4","4.0","4e0","4.5","true","null",'"4"',"9007199254740992"]
      .map(value => '{"expectedVersion":'+value+'}')]) {
    expect(read(body)).toBeUndefined()
    expect(read(body,'"4"')).toBeUndefined()
  }
})

type Reply = (value: {body: Record<string, unknown>; receipt: Record<string,unknown>}) => Response | Promise<Response>
function cell(capability: unknown, respond?:Reply) {
  const profile = {...me,versionedReveal:capability}
  const {pin} = workSession(profile,adapters)
  const requests:{header:string|null; body:Record<string,unknown>}[] = []
  const send: Send = async (path,init) => {
    if (path === "/api/me") return Response.json(profile)
    const url = new URL(path,"http://localhost")
    const [,prefix,host,version,objects,objectType,id,action] = url.pathname.split("/")
    expect([prefix,host,version,objects]).toEqual(["api","host","v1","objects"])
    expect(url.searchParams.get("orgId")).toBe("company")
    expect(url.searchParams.get("environmentId")).toBe("sample")
    const account = objectType === "treasury.CashAccount"
    const property = account ? "expected_balance" : "counted_amount"
    const number = account ? 3 : 1
    if (action === "reveal") {
      const body = JSON.parse(String(init.body)) as Record<string,unknown>
      requests.push({header:new Headers(init.headers).get("if-match"),body})
      const receipt = {objectType,id,version:number,property,actor:"user:reviewer",
        purpose:"Review submitted count",receiptHash:"b".repeat(64)}
      if (respond) return respond({body,receipt})
      return Response.json({receipt,value:account ? 120 : 123})
    }
    const records = objectType === "treasury.CountReview" ? [] : [{
      id:account ? "till" : "count",objectType,version:number,scope:"company/sample",withheld:false,withheldProperties:[],
      masked:{[property]:{revealable:true}},values:account
        ? {status:"counted",resource_code:"Counter",currency:"USD",assigned_cashier_id:"user:cashier",shift_number:1}
        : {account_code:"Counter",shift_number:1},
    }]
    return Response.json({objectType,records,next:null,quarantineCount:0,total:{count:records.length,approximate:false}})
  }
  const queue = () => loadQueue(send,adapters,page.id,pin,"till","",0,"all")
  const reveal = (stamp:string) => showProtected(send,adapters,page.id,pin,"till","reveal-0",stamp)
  return {queue,reveal,requests,profile}
}

test("unadvertised capabilities hide offers and reject a direct reveal without sending a request", async () => {
  for (const capability of [false,undefined,null,"true",1]) {
    const {queue, reveal,requests} = cell(capability)
    const before = await queue()
    expect(before.rows[0]?.next).toBe("")
    expect(before.offers).toHaveLength(0)
    expect(before.detail[0]?.reason).toContain("version checks")
    expect((await reveal(before.stamp)).status).toBe("denied")
    expect(requests).toEqual([])
  }
})

test("two distinct protected fields carry their own strong header and numeric body pins", async () => {
  const {reveal,queue,requests} = cell(true)
  expect(await reveal((await queue()).stamp)).toMatchObject({status:"confirmed",receipt:"b".repeat(64)})
  const shown = await queue()
  expect(shown.detail[0]?.amount).toBe("$120.00")
  expect(shown.hideAfter).toBeGreaterThan(0)
  expect((await reveal(shown.stamp)).status).toBe("confirmed")
  expect(requests).toMatchObject([
    {header:'"3"',body:{expectedVersion:3,property:"expected_balance"}},
    {header:'"1"',body:{expectedVersion:1,property:"counted_amount"}},
  ])
  expect((await queue()).offers.map(entry => entry.label)).toEqual(["Review count"])
})

test("a refusal on the second disclosure hides the first, clears the selection and never retries", async () => {
  for (const status of [400,403,412,503,200]) {
    const {reveal,queue,requests} = cell(true,({receipt}) => receipt.version === 3
      ? Response.json({receipt,value:120})
      : Response.json({receipt:{...receipt,version:2},value:123},{status}))
    expect((await reveal((await queue()).stamp)).status).toBe("confirmed")
    const shown = await queue()
    expect(shown.detail[0]?.amount).toBe("$120.00")
    const refused = await reveal(shown.stamp)
    expect(refused).toMatchObject({status:status === 412 ? "stale" : "denied",after:"queue",receipt:""})
    expect(requests).toHaveLength(2)
    const hidden = await queue()
    expect(hidden.detail[0]?.amount).toBe("")
    expect(hidden.hideAfter).toBe(0)
    expect(hidden.offers.map(entry => entry.label)).toEqual(["Reveal opening float","Reveal submitted count"])
    expect((await reveal(shown.stamp)).status).toBe("stale")
    expect(requests).toHaveLength(2)
  }
})

test("the receipt identifies this actor, property, reason and record before any value is displayed", async () => {
  for (const change of [{actor:"user:other"},{purpose:"other"},{id:"other"},{objectType:"treasury.CashCount"},
    {property:"counted_amount"},{receiptHash:""},{receiptHash:"invalid"},{receiptHash:"sha256:" + "b".repeat(64)}]) {
    const {queue,reveal} = cell(true,({receipt}) => Response.json({receipt:{...receipt,...change},value:120}))
    expect((await reveal((await queue()).stamp)).status).toBe("denied")
    expect((await queue()).detail[0]?.amount).toBe("")
  }
})

test("a changed session or invalidated in-flight receipt cannot restore a previous disclosure", async () => {
  for (const change of ["revoke","clear"]) {
    const {queue,reveal,profile,requests} = cell(true,({receipt}) => {
      if (change === "clear") hideProtected()
      else profile.revision = "2"
      return Response.json({receipt,value:120})
    })
    expect((await reveal((await queue()).stamp)).status).not.toBe("confirmed")
    profile.revision = "1"
    expect((await queue()).detail[0]?.amount).toBe("")
    expect(requests).toHaveLength(1)
  }
})

test("a private text, date, number or yes/no value on a record opens for review under its own purpose", async () => {
  const app = resolveApps(projectOf([makeDesign("records","Requests","Operations","requests")]))[0]!
  const source = app.source
  for (const [kind,sent,shown] of [["text","Alpha","Alpha"],["text","120","120"],["date","2026-01-02","2 Jan 2026"],["int",7,"7"],["bool",false,"No"]] as const) {
    app.model.fields = [app.model.fields[0]!,{key:"secret",label:"Secret",kind,required:true}]
    const roles = [...new Set(recordPage(app,"a".repeat(64)).bindings.flatMap(binding => binding.roles))]
    const profile = {...me,roles,versionedReveal:true,operationPages:[recordPage(app,"a".repeat(64))]}
    const records = [recordsAdapter(app)]
    const {pin} = workSession(profile,records)
    let purpose = ""
    const send: Send = async (path,init) => {
      if (path === "/api/me") return Response.json(profile)
      if (new URL(path,"http://localhost").pathname.endsWith("/reveal")) {
        purpose = String((JSON.parse(String(init.body)) as {purpose:unknown}).purpose)
        return Response.json({value:sent,receipt:{objectType:source + ".Record",id:"r1",version:2,property:"secret",actor:"user:reviewer",purpose,receiptHash:"b".repeat(64)}})
      }
      const rows = path.includes(source + ".Record") ? [{id:"r1",objectType:source + ".Record",version:2,scope:"company/sample",withheld:false,withheldProperties:[],
        masked:{secret:{revealable:true}},values:{name:"One",reference:"r1",stage:app.model.initial,revision:1,created_by:"user:other",updated_by:"user:other",secret:"•••"}}] : []
      return Response.json({objectType:source + ".Record",records:rows,next:null,quarantineCount:0,total:{count:rows.length,approximate:false}})
    }
    const queue = () => loadQueue(send,records,app.id,pin,"r1","",0,"all")
    const fact = (view:Awaited<ReturnType<typeof queue>>) => view.detail[0]?.facts.find(item => item.label === "Secret")?.value
    const before = await queue()
    expect([fact(before),before.offers.filter(offer => offer.reveal).map(offer => offer.label)]).toEqual(["Private",["Reveal Secret"]])
    expect(await showProtected(send,records,app.id,pin,"r1","reveal-0",before.stamp)).toMatchObject({status:"confirmed"})
    const after = await queue()
    expect([fact(after),after.offers.filter(offer => offer.reveal),purpose]).toEqual([shown,[],"Review Secret"])
    hideProtected()
  }
})
