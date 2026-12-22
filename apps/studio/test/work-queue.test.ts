import { expect, test } from "bun:test"
import { fieldSwitch, loadQueue, prepareStep, submitStep, unavailableQueue } from "../exact/work-actions.ts"
import { openWork, readRows, workNames, workReturn, workSession, type Send } from "../exact/work-session.ts"
import { workOrigin } from "../exact/value-origin-work.ts"
import { flatRef } from "../exact/value-origin.ts"
import { receivables } from "../exact/receivables.ts"
import { sessionOwner, studioIdentity } from "../exact/operations.ts"
import { cashCount } from "../exact/cash-count.ts"
import { bindCommand, validatePage, type WorkPage } from "../exact/work-pages.ts"

test("browser tools require a signed workspace opt-in that changes the active scope", async () => {
  const account = {user:{id:"u",name:"User",email:"member@example.test"},
    organization:{id:"company",role:"member",name:"Company"},environmentId:"dev"}
  const read = (browserTools:unknown) => studioIdentity(async () => Response.json({...account,studioFeatures:{browserTools}}))
  const baseline = await read(undefined)
  expect(baseline.browserTools).toBe(false)
  for (const disabled of [false,null,1,"true"]) expect(await read(disabled)).toEqual(baseline)
  const enabled = await read(true)
  expect(enabled.browserTools).toBe(true)
  expect(enabled.workspacePin).not.toBe(baseline.workspacePin)
  expect(JSON.parse(enabled.workspacePin)).toMatchObject({user:"u",org:"company",browserTools:true})
})

test("losing a workspace restores account selection without accepting a different workspace", async () => {
  const account = { user:{id:"u",name:"User",email:"member@example.test"}, operations:true, organization:null,
    sessionPin:"current", studio:true }
  const read = (body:unknown) => studioIdentity(async (path,init) => {
    expect(path).toBe("/api/me")
    return new Headers(init.headers).get("x-norn-session-projection") === "1"
      ? new Response(null,{status:403}) : Response.json(body)
  }, "https://work.example.test")
  expect(await read(account)).toMatchObject({ signedOut:false, operations:true, org:"", workspacePin:"",
    pin:JSON.stringify(["u",null,"current"]), designer:false, workApps:[] })
  for (const body of [null, {}, {...account, organization:{id:"other",name:"Other"}}, {...account,sessionPin:""}])
    await expect(read(body)).rejects.toThrow("Session unavailable")
})

test("a page address belongs to one person in one organization, whatever session they are in", async () => {
  const owner = (user:string,org:string|null,pin:string) => sessionOwner(JSON.stringify([user,org,pin]))
  expect(owner("alex","team","first")).toBe(owner("alex","team","second"))
  expect(new Set([owner("alex","team","a"),owner("sam","team","a"),owner("alex","practice","a")]).size).toBe(3)
  expect([owner("alex",null,"a"),sessionOwner("")]).toEqual(["",""])
  const read = (id:string) => studioIdentity(async path => path === "/api/me"
    ? Response.json({user:{id,name:id,email:id+"@example.test"},operations:true,organization:{id:"team",name:"Team"},sessionPin:"s-"+id,roles:[]})
    : new Response(null,{status:404}), "https://work.example.test")
  expect((await read("alex")).owner).toBe(owner("alex","team","any"))
  expect((await read("sam")).owner).toBe(owner("sam","team","any"))
})

test("asking who is signed in reads only the session and agrees with the full profile", async () => {
  const calls:string[] = []
  let status = 200
  const ask = (locale:string) => studioIdentity(async path => {
    calls.push(path)
    if (path !== "/api/me") return new Response(null,{status:404})
    return status === 200 ? Response.json({user:{id:"u",name:"User",email:"member@example.test"},operations:true,
      organization:{id:"team",name:"Team"},sessionPin:"current",environmentId:"local",revision:"1",roles:["collector"],operationPages:[],practice:false,principal:"user:u"})
      : new Response(null,{status})
  }, "https://work.example.test", "https://work.example.test", locale)
  const presence = await ask("")
  expect(calls).toEqual(["/api/me"])
  const full = await ask("en")
  expect([presence.pin,presence.workspacePin,presence.signedOut]).toEqual([full.pin,full.workspacePin,false])
  status = 401
  expect(await ask("")).toMatchObject({signedOut:true,pin:""})
  status = 503
  await expect(ask("")).rejects.toThrow("Session unavailable")
})

test("a signed account without a Work service returns to the workspace picker on membership removal", async () => {
  const account = {user:{id:"u", name:"User", email:"member@example.test"}, organization:null}
  const calls:string[] = []
  const read = (body:unknown) => studioIdentity(async (path,init) => {
    calls.push(path)
    return new Headers(init.headers).get("x-norn-session-projection") === "1"
      ? new Response(null,{status:403}) : Response.json(body)
  }, "", "https://studio.example.test")
  expect(await read(account)).toMatchObject({ signedOut:false, operations:false, org:"", workspacePin:"",
    pin:JSON.stringify(["u",null]), designer:false, workApps:[] })
  expect(calls).toEqual(["/api/me","/api/me"])
  await expect(read({...account,organization:{id:"other",name:"Other"}})).rejects.toThrow("Session unavailable")
})

const objectType = "receivables.Receivable"
const scope = "office/local"
const programs = [receivables, cashCount]
const page: WorkPage = {
  id: "receivables", title: "Receivables", size: 12, source: objectType, definition: "a".repeat(64), accent: "indigo",
  bindings: [{ action: "receivables.request_evidence", scope: "record", after: "record", roles: ["collector"],
    ids: ["receivable", "request"], inputs: [{name:"request_code",kind:"text"},{name:"reason",kind:"text"}] }],
}
const me = { operations: true, principal:"user:sam", clock:{date:"2026-03-01",timezone:"UTC",asOf:"2026-03-01T10:00:00.000Z"}, organization: {id:"office"}, user: {id:"sam"}, roles: ["collector"], environmentId: "local",
  revision: "1", sessionPin: "current", practice: false, operationPages: [page] }
const { pin } = workSession(me, programs)
function order(n: number) {
  const id = "ORD-" + String(n).padStart(3,"0")
  return { objectType, scope, id, version: 1, withheld: false, withheldProperties: [] as string[],
    values: { order_ref: id, currency: "USD", customer: "Business " + n, account_ref: "Bank", amount_minor: 10000,
      reported_minor: n === 201 ? 3000 : 0, report_reference: n === 201 ? "Payment" : "", received_minor: 0, status: "open" } }
}

function transport(overrides: Record<string,unknown> = {}, changeSession = false) {
  const calls: string[] = []
  const send: Send = async (path,init) => {
    calls.push(path)
    if (path === "/api/me") return Response.json(changeSession && calls.length > 1 ? { ...me,sessionPin:"changed" } : me)
    expect(init.method ?? "GET").toBe("GET")
    const url = new URL(path,"http://127.0.0.1")
    const type = url.pathname.split("/").at(-1)
    expect(url.searchParams.get("orgId")).toBe("office")
    expect(url.searchParams.get("environmentId")).toBe("local")
    expect(new Headers(init.headers).get("x-norn-session")).toBe(me.sessionPin)
    const result = { objectType:type,records:[] as unknown[],quarantineCount:0,next:null,total:{count:0,approximate:false} }
    if (type !== objectType) return Response.json(result)
    if (url.searchParams.get("after") === "after/200+")
      return Response.json({ ...result,total:undefined,records:[order(201)] })
    return Response.json({ ...result, records:Array.from({length:200},(_,i) => order(i+1)), next:"after/200+",
      total:{count:201,approximate:false},...overrides })
  }
  return { calls, send }
}

test("a single exception after the first native page is visible and totals cover both pages", async () => {
  const { calls,send } = transport()
  const queue = await loadQueue(send,programs,page.id,pin,"","",0,"attention")
  expect(queue.rows.map(item => item.id)).toEqual(["ORD-201"])
  expect(queue.rows[0]?.next).toBe("Request evidence")
  expect([queue.all,queue.waiting,queue.count]).toEqual([201,1,1])
  expect(queue.metrics.map(m => m.value)).toEqual(["$20,100.00","$0.00","$20,100.00"])
  expect(calls.filter(s => s.includes("after="))).toHaveLength(1)
  expect((await loadQueue(send,programs,page.id,pin,"","",12,"all")).rows).toHaveLength(12)
  expect((await loadQueue(send,programs,page.id,pin,"","",0,"received")).rows).toEqual([])
  expect((await loadQueue(send,programs,page.id,pin,"","",0,"outstanding")).count).toBe(201)
})

test("names are looked up during the closing session check, which still follows every record read", async () => {
  const events:string[] = []
  const load = (changed = false) => {
    events.length = 0
    let checks = 0, release = () => {}
    const checking = new Promise<void>(resolve => { release = resolve })
    const { send } = transport({records:[{...order(1),values:{...order(1).values,assigned_to:"user:kim"}}],next:null,total:{count:1,approximate:false}})
    return loadQueue(async (path,init) => {
      const name = path === "/api/me" ? "check" : path.startsWith("/api/work/people") ? "names" : "read"
      events.push(name)
      if (name === "names") {
        await checking
        return Response.json({format:"norn-member-names/1",revision:me.revision,names:{"user:kim":"Kim"}})
      }
      if (name === "check" && ++checks === 2) {
        release()
        if (changed) return Response.json({...me,sessionPin:"changed"})
      }
      const answer = await send(path,init)
      if (name === "read") events.push("answered")
      return answer
    },programs,page.id,pin,"","",0,"all")
  }
  expect((await load()).rows).toHaveLength(1)
  expect(events.filter(event => event === "check")).toHaveLength(2)
  expect(events.lastIndexOf("check")).toBeGreaterThan(events.lastIndexOf("answered"))
  expect(events.lastIndexOf("answered")).toBeGreaterThan(events.lastIndexOf("read"))
  await expect(load(true)).rejects.toThrow("Workspace changed")
})

test("next case follows the current filter across page boundaries and wraps to the first match", async () => {
  const records = Array.from({length:16},(_,i) => {
    const row = order(i+1)
    return {...row,values:{...row.values,reported_minor:3000,report_reference:"Payment " + (i+1)}}
  })
  const {send} = transport({records,next:null,total:{count:records.length,approximate:false}})
  const read = (id:string,offset:number,term = "") => loadQueue(send,programs,page.id,pin,id,term,offset,"attention")
  const lastOnPage = await read("ORD-012",0)
  expect([lastOnPage.next,lastOnPage.nextStart]).toEqual(["ORD-013",12])
  const next = await read(lastOnPage.next,lastOnPage.nextStart)
  expect(next.rows[0]?.id).toBe(next.detail[0]?.id)
  const last = await read("ORD-016",12)
  expect([last.next,last.nextStart]).toEqual(["ORD-001",0])
  const filtered = await read("ORD-016",0,"ORD-01")
  expect([filtered.next,filtered.nextStart]).toEqual(["ORD-010",0])
  expect((await read("ORD-016",0,"ORD-016")).next).toBe("")
})

test("uncertain counts, quarantined sources and withheld data cannot claim a complete queue or permit a write", async () => {
  for (const patch of [
    {total:{count:200,approximate:true}},
    {quarantineCount:1},
    {records:[{...order(1),withheld:true}],next:null,total:{count:1,approximate:false}},
    {records:[{...order(201),withheldProperties:["confidential"]}],next:null,total:{count:1,approximate:false}},
  ]) {
    const {send} = transport(patch)
    const queue = await loadQueue(send,programs,page.id,pin,"ORD-201","",0,"attention")
    expect([queue.incomplete,queue.metrics,queue.imports,queue.offers]).toEqual([true,[],false,[]])
  }
})

test("duplicate rows, truncated totals, bad cursors and foreign records refuse the read", async () => {
  for (const fields of [
    {records:[order(1),order(1)]}, {records:[order(1)]},
    {records:[],next:"again"}, {records:[{...order(1),scope:"other/local"}]},
  ]) {
    const get = async () => JSON.stringify({objectType,quarantineCount:0,next:null,total:{count:2,approximate:false},...fields})
    await expect(readRows(get,scope,objectType)).rejects.toThrow()
  }
})

test("a session change on read clears the projection and a stale proof never reaches a write", async () => {
  const lost = transport({},true)
  const queue = await loadQueue(lost.send,programs,page.id,pin,"ORD-201","",0,"attention").catch(unavailableQueue)
  expect(queue.available).toBe(false)
  expect([queue.rows,queue.detail,queue.metrics,queue.offers]).toEqual([[],[],[],[]])
  const {send,calls} = transport()
  const input = [page.id,pin,"ORD-201","request_evidence",""] as const
  expect((await prepareStep(send,programs,...input,"expired")).status).toBe("stale")
  expect((await submitStep(send,programs,...input,"forged")).status).toBe("stale")
  expect(calls.some(path => path.includes("/actions/"))).toBe(false)
})

test("an ended session asks for sign-in, and only a lost read says the records are unavailable", async () => {
  const input = [page.id,pin,"ORD-201","request_evidence","","stamp"] as const
  const answer = (status: number): Send => async () => new Response("{}",{status})
  expect((await prepareStep(answer(401),programs,...input)).status).toBe("expired")
  expect((await submitStep(answer(401),programs,...input)).status).toBe("expired")
  expect((await prepareStep(answer(503),programs,...input)).status).toBe("failed")
  const gate = async (send: Send) => (await workReturn(send,pin,"","","","",{ value:"", answers:[] })).gate
  expect(await gate(answer(401))).toBe("expired")
  expect(await gate(answer(503))).toBe("")
  expect(await gate(async () => { throw new TypeError("offline") })).toBe("")
  expect(await gate(async () => Response.json(me))).toBe("")
  expect(await gate(async () => Response.json({ ...me,sessionPin:"changed" }))).toBe("changed")
  expect(await gate(async () => Response.json({ ...me,organization:null,principal:undefined }))).toBe("changed")
})

test("a draft survives sign-in for the same person and workspace and nobody else", async () => {
  const send: Send = async () => new Response(null,{status:401})
  const none = { value:"", answers:[] }, form = { value:"", locale:"ar", answers:[{ key:"reason", value:"Slip is missing" }] }
  const again = (change: (parts: any[]) => void) => { const parts = JSON.parse(pin); change(parts); return JSON.stringify(parts) }
  const hold = (answers: unknown[] = form.answers) => workReturn(send,pin,"",page.id,"ORD-201","request_evidence",{ ...form, answers },1000)
  const read = (who: string, saved: string, now = 2000) => workReturn(send,who,saved,"","","",none,now)
  const kept = { page:page.id, record:"ORD-201", step:"request_evidence", value:"", answers:[{ key:"reason", value:"Slip is missing" }] }
  const { saved } = await hold()
  expect(saved).not.toBe("")
  expect(await read(again(parts => { parts[5] = "next session" }),saved)).toMatchObject({ ...kept, saved, gate:"expired" })
  for (const other of [again(parts => { parts[0] = "user:other" }), again(parts => { parts[1] = "elsewhere" }), again(parts => { parts[2] = "prod" })])
    expect(await read(other,saved)).toMatchObject({ saved:"", page:"", step:"", answers:[] })
  expect((await read(pin,saved,1000 + 12 * 60 * 60 * 1000 + 1)).saved).toBe("")
  const onRecord = (who: string, id: string) => workReturn(send,who,saved,page.id,id,"",none,2000)
  expect(await onRecord(pin,"ORD-201")).toMatchObject({ step:"request_evidence", gate:"", answers:form.answers })
  expect((await onRecord(pin,"ORD-202")).answers).toEqual([])
  expect((await onRecord(again(parts => { parts[0] = "user:other" }),"ORD-201")).answers).toEqual([])
  expect(saved).not.toContain("|")
  for (const broken of ["","{}","not json",saved.slice(1)]) expect((await read(pin,broken)).step).toBe("")
  expect((await hold([{ key:1 }])).saved).toBe("")
  expect((await hold([{ key:"reason", value:"\"".repeat(9000) }])).saved).toBe("")
})

test("an installed action has one destination, scope, set of targets and input schema", () => {
  const binding = page.bindings[0]!
  const command = { action:binding.action, ids:{receivable:"A",request:"B"}, input:{request_code:"B",reason:"Follow up"} }
  expect(bindCommand(page,"record",command)).toBe(binding)
  expect(() => bindCommand(page,"setup",command)).toThrow()
  expect(() => bindCommand(page,"record",{...command,ids:{request:"B"}})).toThrow()
  expect(() => bindCommand(page,"record",{...command,input:{...command.input,reason:1}})).toThrow()
  expect(() => validatePage({...page,bindings:[{...binding,after:"other"}]},receivables)).toThrow()
  expect(() => validatePage({...page,bindings:[binding,binding]},receivables)).toThrow()
})

test("hand-composed records add no generated record surfaces", async () => {
  const { send: read } = transport()
  const send: Send = (path,init) => path === "/api/work/model" ? Promise.resolve(new Response(null,{status:404})) : read(path,init)
  const queue = await loadQueue(send,programs,page.id,pin,"ORD-001","",0,"all")
  expect([queue.columns, queue.table]).toEqual([[], []])
  expect(queue.detail[0]).toMatchObject({ groups: [], states: [], transitions: [], timers: [], claims: [], related: [], reveals: [],
    activity: [], activityState: "" })
})

test("a total lists the amounts it adds up, and never lists or counts anything when a record is hidden", async () => {
  const total = flatRef({ kind:"count", source:page.id, metric:"ordered", asOf:null })
  const found = await workOrigin(transport().send,programs,pin,total)
  expect(found).toMatchObject({ value:{state:"shown",text:"$20,100.00"}, method:{state:"shown",kind:"total"}, inputs:{state:"shown",more:false} })
  expect(found.inputs.items).toHaveLength(201)
  expect(found.inputs.items[0]).toMatchObject({ id:"ORD-201", value:{state:"shown",text:"$100.00"}, ref:{kind:"field",id:"ORD-201",field:"ordered"} })
  const hidden = await workOrigin(transport({records:[{...order(1),withheld:true}],next:null,total:{count:1,approximate:false}}).send,programs,pin,total)
  expect(hidden).toMatchObject({ value:{state:"unavailable",text:""}, method:{state:"not-recorded",steps:[]}, inputs:{state:"unavailable",items:[],more:false} })
  const part = await workOrigin(transport().send,programs,pin,found.inputs.items[0]!.ref)
  expect(part).toMatchObject({ available:true, label:"Order value", value:{text:"$100.00"}, method:{state:"shown",kind:"stored"}, record:{type:page.id,id:"ORD-201"} })
  const due = await workOrigin(transport().send,programs,pin,{...found.inputs.items[0]!.ref,field:"outstanding"})
  expect([due.method.kind,due.inputs.items.map(item => [item.id,item.label])]).toEqual(["difference",[["amount_minor","Order value"],["received_minor","Recorded received"]]])
  await expect(workOrigin(transport({},true).send,programs,pin,total)).rejects.toThrow("Workspace changed")
})

function naming(answer: (path: string) => Promise<Response>) {
  const { send } = transport(), calls: string[] = []
  const named: Send = async (path, init) => {
    calls.push(path.split("?")[0]!)
    if (path.startsWith("/api/work/people?")) return answer(path)
    const response = await send(path, init)
    if (!path.includes("/objects/" + objectType)) return response
    const body = await response.json() as { records: { values: Record<string, unknown> }[] }
    body.records[0]!.values.last_applied_by = "user:lee"
    return Response.json(body)
  }
  return { send: named, calls }
}
const lee = () => Response.json({ format: "norn-member-names/1", revision: me.revision, names: { "user:lee": "Lee" } })

test("records never wait for a name, and a known name is not asked for again", async () => {
  let arrive = (_: Response) => {}
  const { send, calls } = naming(() => new Promise(done => { arrive = done }))
  const early = await openWork(send, programs, page.id, pin)
  await early.context.read(objectType)
  expect([early.context.names!.get("user:lee"), early.naming]).toEqual(["…", true])
  expect(calls.slice(-2)).toEqual(["/api/work/people", "/api/me"])
  const before = calls.length
  await early.check()
  expect(calls.length).toBe(before)
  await early.check()
  expect(calls.length).toBe(before + 1)
  const waiting = workNames(pin, "")
  arrive(lee())
  expect(await waiting).toEqual({ ready: true })
  const later = await openWork(send, programs, page.id, pin)
  await later.context.read(objectType)
  expect([later.context.names!.get("user:lee"), later.naming]).toEqual(["Lee", false])
  expect(calls.filter(path => path === "/api/work/people")).toHaveLength(1)
})

test("a short declared choice is a switch, and a long or open one is a list", () => {
  const options = (...labels: string[]) => labels.map((label, at) => ({ id: String(at), label }))
  const ids = (kind: "bool" | "enum" | "reference", ...labels: string[]) => fieldSwitch({ kind, options: options(...labels) }).items.map(item => item.id)
  expect(ids("bool")).toEqual(["true", "false"])
  expect(ids("enum", "Credit", "Debit")).toEqual(["0", "1"])
  expect(fieldSwitch({ kind: "enum", options: options("Credit", "Debit") }).pills).toBe(true)
  expect(ids("enum", "Only one")).toEqual([])
  expect(ids("enum", "A", "B", "C", "D", "E")).toEqual([])
  expect(ids("enum", "Returned to the supplier", "Kept in the warehouse")).toEqual([])
  expect(ids("reference", "Credit", "Debit")).toEqual([])
})
