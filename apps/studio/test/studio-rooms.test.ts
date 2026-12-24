import { expect, test } from "bun:test"
import { mkdir, mkdtemp, rm } from "node:fs/promises"
import { homedir } from "node:os"
import { join, resolve } from "node:path"
import { runOperationsHost } from "../scripts/operations-host.ts"
import { roomClaims, type RoomDirectory } from "../scripts/studio-rooms-host.ts"
import { workSession, type Send } from "../exact/work-session.ts"
import { roomAction, roomInbox, threadActivity } from "../exact/studio-rooms.ts"
import { workActivity } from "../exact/studio-work-stream.ts"
import { loadInbox } from "../exact/work-actions.ts"
import { adapters, studioIdentity } from "../exact/operations.ts"

const model = resolve(import.meta.dir,"../../../packs/studio-ui/exact/rooms.norn.ts")
const scope = "?orgId=one&environmentId=dev"
const spaces = ["team"]
const assignments = {
  lead: {spaces,steward:true,desks:["desk"],publishers:["news"],memberships:["chat"],writers:["chat"]},
  first: {spaces,requests:["desk"],audience:["news"],voters:["news"],memberships:["chat"],writers:["chat"]},
  second: {spaces,requests:["desk"],audience:["news"]},
} satisfies RoomDirectory

async function signIn(origin:string, user:string, org="one") {
  let cookie = ""
  const send: Send = async (path,init) => {
    const response = await fetch(origin+path,{...init,headers:{origin,cookie,...init.headers}})
    cookie = response.headers.get("set-cookie")?.split(";")[0] ?? cookie
    return response
  }
  const profile = async () => (await send("/api/me",{})).json()
  const enter = await send("/api/demo/actors/"+user,{method:"POST",headers:{"content-type":"application/json"},body:"{}"})
  expect(enter.status).toBe(200)
  const activate = await send("/api/workspaces/"+org+"/activate",{method:"POST",headers:{"x-norn-session":(await profile()).sessionPin}})
  expect(activate.status).toBe(200)
  const me = await profile()
  const headers = {"x-norn-session":me.sessionPin,"x-norn-revision":me.revision}
  const request = (path:string,init:RequestInit={}) => send("/api/host"+path,{...init,headers:{...init.headers,...headers}})
  const read = (type:string,extra="") => request("/v1/objects/rooms."+type+"?orgId="+org+"&environmentId=dev"+extra)
  const call = (action:string, ids:Record<string,string>,input:object,idempotencyKey=crypto.randomUUID() as string) =>
    request("/v2/actions/rooms."+action+"?orgId="+org+"&environmentId=dev",{method:"POST",
      headers:{"content-type":"application/json"},body:JSON.stringify({ids,input,idempotencyKey})})
  const id = (suffix:string) => me.rooms.prefix+suffix
  const post = (room:string,title:string) => call("post",{room,thread:id(title)},{id:id(title),title},title)
  const reply = (thread:string,body:string) => call("reply",{thread,entry:id(body)},{body},body)
  return {send,profile,me,request,read,call,id,post,reply}
}

async function success(response:Promise<Response>) {
  const result = await response
  const body = await result.text()
  if (!result.ok) throw Error(result.status+" "+body)
  return JSON.parse(body)
}

test("a thread timeline distinguishes withheld, uncertain and attributed events",()=>{
  const entry = {objectType:"rooms.WorkThread",id:"a",day:"2026-01-01"}
  const change = (attribution:string) => ({...entry,change:{kind:"changed",attribution,actions:[{actor:"user:reader"}]}})
  const events = threadActivity({entries:[change("recorded"),change("none"),change("unclear"),{...entry,partial:true}]},"a")
  expect(events.map(e=>e.by)).toEqual(["reader","","",""])
  expect(events.slice(1).map(e=>e.value)).toEqual(["No attribution recorded","Attribution uncertain","Details withheld"])
  expect(()=>threadActivity({entries:[change("recorded")]},"b")).toThrow()
})

test("room assignments must be bounded and writable grants require membership",()=>{
  const keys = Array.from({length:64},(_,i)=>"r"+i)
  expect(roomClaims({one:{spaces,memberships:keys}},"one")?.attributes.room_memberships).toHaveLength(64)
  expect(()=>roomClaims({one:{spaces,memberships:[...keys,"extra"]}},"one")).toThrow()
  expect(()=>roomClaims({one:{spaces,writers:["other"]}},"one")).toThrow()
  expect(()=>roomClaims({one:{spaces,voters:["other"]}},"one")).toThrow()
})

test("signed Work sessions enforce room scope, disclosure and replay",async()=>{
  const check = Bun.spawnSync(["norn","check","--source",model,"--org","one","--env","dev","--foundation","--strict-anchoring","--format","compact"])
  expect(JSON.parse(check.stdout.toString()).admitted).toBe(true)
  const root = join(homedir(),".cache","agent-scratch")
  await mkdir(root,{recursive:true})
  const home = await mkdtemp(join(root,"studio-rooms-test-"))
  const rooms = structuredClone(assignments)
  const host = await runOperationsHost({
    home,port:0,assets:home,identity:{kind:"sample"},revision:()=>"v1",
    roomAccess:(actor,pin)=>actor==="user:first" && pin.orgId==="one" && pin.room==="chat" && pin.pin==="notes" &&
      rooms.first.memberships.includes(pin.room)
      ? {space:"team",edit:true,publish:false,bindings:[],actions:[],thread:"Messages"} : null,
    users:Object.keys(rooms).map(id=>({id,name:id,workspaceRoles:{one:["worker"],two:["worker"],legacy:["worker"]}})),
    workspaces:[
      {id:"one",name:"One",environmentId:"dev",practice:true,sourcePaths:{rooms:model},rooms},
      {id:"two",name:"Two",environmentId:"dev",practice:true,sourcePaths:{rooms:model},rooms:assignments},
      {id:"legacy",name:"Legacy",environmentId:"dev",practice:true,sourcePaths:{purchasing:resolve(import.meta.dir,"../exact/purchasing.norn.ts")}},
    ],
  })
  try {
    const lead = await signIn(host.url,"lead")
    const first = await signIn(host.url,"first")
    const second = await signIn(host.url,"second")
    await success(lead.call("create_space",{space:"team"},{id:"team",title:"Team"}))
    for (const [room,mode] of [["chat","room"],["desk","helpdesk"],["news","broadcast"]] as const)
      await success(lead.call("create_room",{space:"team",room},{id:room,title:room,mode}))
    const draft = "/v1/rooms/chat/pins/notes/draft"+scope
    const initial = await first.request(draft)
    expect(initial.status).toBe(200)
    expect(initial.headers.get("x-norn-pin-sequence")).toBe("0")
    expect((await lead.request(draft)).status).toBe(403)
    const receipt = await success(first.post("desk","alpha"))
    await success(second.post("desk","beta"))
    const alpha = first.id("alpha"), beta = second.id("beta")
    await success(first.reply(alpha,"private"))
    await success(lead.reply(beta,"response"))
    for (const [actor,own,other,hidden] of [[first,alpha,beta,"response"],[second,beta,alpha,"private"]] as const) {
      const list = await success(actor.read("WorkThread"))
      expect(list.total.count).toBe(1)
      expect(list.records.map((r:{id:string})=>r.id)).toEqual([own])
      expect(JSON.stringify(list)).not.toContain(other)
      const entries = await success(actor.read("ThreadEntry"))
      expect(entries.total.count).toBe(1)
      expect(JSON.stringify(entries)).not.toContain(hidden)
      expect((await actor.read("WorkThread/"+other)).status).toBe(404)
      const blocked = await actor.reply(other,"blocked")
      const absent = await actor.reply("missing","blocked")
      expect(blocked.ok).toBe(false)
      expect(blocked.status).toBe(absent.status)
      expect(await blocked.text()).toBe(await absent.text())
      const invisible = await actor.request("/v1/activity"+scope+"&objectType=rooms.WorkThread&id="+other)
      expect(invisible.status).toBe(404)
      const activity = await success(actor.request("/v1/activity"+scope+"&objectType=rooms.WorkThread"))
      expect(activity.entries.length).toBeGreaterThan(0)
      expect(activity.entries.every((e:{id:string})=>e.id===own)).toBe(true)
    }
    expect((await success(lead.read("WorkThread"))).total.count).toBe(2)
    expect((await success(lead.read("ThreadEntry"))).total.count).toBe(2)
    expect((await success(first.post("desk","alpha"))).receiptHash).toBe(receipt.receiptHash)
    expect((await second.call("post",{room:"desk",thread:alpha},{id:alpha,title:"alpha"},"alpha")).ok).toBe(false)
    expect((await first.request("/v1/activity"+scope)).ok).toBe(false)
    expect((await first.request("/v1/activity"+scope+"&objectType=rooms.Unknown")).ok).toBe(false)
    expect((await first.send("/api/host/v1/objects/rooms.Room"+scope,{})).ok).toBe(false)
    expect((await first.request("/v1/objects/rooms.Room")).ok).toBe(false)
    expect((await first.request("/v1/objects/rooms.Room"+scope+"&orgId=one")).ok).toBe(false)
    expect((await first.request("/v1/objects/rooms.Room?orgId=two&environmentId=dev")).ok).toBe(false)
    const other = await signIn(host.url,"first","two")
    expect((await success(other.read("WorkThread"))).total.count).toBe(0)
    await success(lead.post("news","announcement"))
    const news = lead.id("announcement")
    await success(first.read("WorkThread/"+news))
    expect((await first.post("news","forbidden")).ok).toBe(false)
    expect((await second.reply(news,"forbidden")).ok).toBe(false)
    await success(first.call("vote",{thread:news,vote:first.id("yes")},{support:true}))
    expect((await second.call("vote",{thread:news,vote:second.id("yes")},{support:true})).ok).toBe(false)
    await success(first.post("chat","shared"))
    await success(lead.reply(first.id("shared"),"welcome"))
    expect((await second.read("WorkThread/"+first.id("shared"))).ok).toBe(false)
    const identity = await studioIdentity(first.send,host.url)
    expect(identity.workHome).toBe("@inbox")
    const items = identity.workspaces[0]!.pages
    expect(items.filter(item=>item.id.startsWith("room--")).map(item=>item.icon).sort()).toEqual(["symbol:globe","symbol:help","symbol:people"])
    const inbox = await roomInbox(first.send,adapters,identity.workPin,"@inbox","",0)
    expect(inbox.rows.map(row=>row.id).sort()).toEqual([alpha,news,first.id("shared")].sort())
    const detail = await roomInbox(first.send,adapters,identity.workPin,"room--desk",alpha,0)
    expect(detail.entries.map(e=>e.body)).toEqual(["private"])
    expect(detail.historyAvailable).toBe(true)
    expect(detail.activity.length).toBeGreaterThan(0)
    const move = await roomAction(first.send,adapters,identity.workPin,"room--desk",alpha,"triage","working",detail.key)
    expect(move.ok).toBe(true)
    const working = await roomInbox(first.send,adapters,identity.workPin,"queue--working","",0)
    expect(working.rows.map(row=>row.id)).toEqual([alpha])
    expect((await success(lead.read("TriageState"))).total.count).toBe(0)
    const marked = await roomInbox(first.send,adapters,identity.workPin,"room--desk",alpha,0)
    expect((await roomAction(first.send,adapters,identity.workPin,"room--desk",alpha,"triage","snoozed",marked.key)).ok).toBe(true)
    expect((await roomInbox(first.send,adapters,identity.workPin,"queue--snoozed","",0)).rows.map(r=>r.id)).toEqual([alpha])
    const snoozed = await roomInbox(first.send,adapters,identity.workPin,"room--desk",alpha,0)
    expect((await roomAction(first.send,adapters,identity.workPin,"room--desk",alpha,"pin","yes",snoozed.key)).ok).toBe(true)
    const pinned = await roomInbox(first.send,adapters,identity.workPin,"room--desk",alpha,0)
    expect(pinned.detail[0]?.important).toBe(true)
    expect(pinned.detail[0]?.until).toBe(snoozed.detail[0]?.until)
    const staffPin = workSession(lead.me,adapters).pin
    const desk = await roomInbox(lead.send,adapters,staffPin,"room--desk",alpha,0)
    expect(desk.total).toBe(2)
    expect((await roomAction(lead.send,adapters,staffPin,"room--desk",alpha,"triage","settled",desk.key)).ok).toBe(true)
    const closed = await roomInbox(first.send,adapters,identity.workPin,"queue--settled","",0)
    expect(closed.rows.map(row=>row.id)).toEqual([alpha])
    rooms.first.memberships=[]
    rooms.first.writers=[]
    expect((await first.read("Room")).status).toBe(409)
    expect((await first.request(draft)).status).toBe(409)
    const removed = await signIn(host.url,"first")
    expect((await removed.request(draft)).status).toBe(403)
    expect((await removed.read("WorkThread/"+first.id("shared"))).ok).toBe(false)
    expect((await removed.post("chat","shared")).ok).toBe(false)
    const legacy = await signIn(host.url,"first","legacy")
    expect(legacy.me.rooms).toBeUndefined()
    const active = workSession(legacy.me,adapters)
    expect(await loadInbox(legacy.send,adapters,active.pin)).toEqual([])
    expect((await studioIdentity(legacy.send,host.url)).workPin).toBe(active.pin)
  } finally {
    await host.close()
    await rm(home,{recursive:true,force:true})
  }
},30000)

test.each([true,false])("managed Work preserves assigned pages with rooms enabled = %s",async enabled=>{
  const { hostedDirectory } = await import("../scripts/operations-directory.ts")
  const { login } = await import("../scripts/check-studio-authoring.ts")
  const root = join(homedir(),".cache","agent-scratch")
  await mkdir(root,{recursive:true})
  const home = await mkdtemp(join(root,"studio-rooms-test-"))
  const directory = hostedDirectory({
    users:["lead","first","second"].map(id=>({id,name:id})),
    workspaces:[{id:"company",name:"Team",environmentId:"dev",practice:false,...(enabled ? {rooms:assignments} : {}),
      studio:{members:["lead","first","second"],authors:["lead"],publishers:["lead"],managers:["lead"]}}],
  })
  const start = () => runOperationsHost({home,port:0,assets:home,identity:{kind:"sample"},revision:()=>"v1",
    definitions:resolve(import.meta.dir,"../exact"),...directory})
  let host = await start()
  try {
    const lead = await login(host,"lead")
    expect((await lead.profile()).workHome).toBe("")
    await lead.run("apps","+records","create",{title:"Notes",workflow:"simple",firstField:"Topic"})
    await lead.run("people","+","save",{user:"first",duty:"company_notes_editor"},"notes")
    await lead.release()
    const user = await login(host,"first")
    const identity = await user.profile()
    expect(identity.spaces[0]?.label).toBe(enabled ? "Action Inbox" : "My work")
    expect(identity.workHome).toBe("@inbox")
    expect(identity.workApps.map(app=>app.id)).toEqual(["notes"])
    expect((await loadInbox(user.send,adapters,identity.workPin)).map(group=>group.id)).toEqual(["notes"])
    await user.act("","create-record",{reference:"note-1",name:"Planning"},"","notes")
    const record = (await user.queue("","notes")).rows[0]!.id
    const history = await workActivity(user.send,adapters,"notes",identity.workPin,record)
    expect(history.available).toBe(true)
    expect(history.entries[0]?.label).toBe("Created")
    const me = await user.me()
    const mixed = new URLSearchParams({orgId:"company",environmentId:"dev",page:"notes",record,objectType:"rooms.WorkThread"})
    const response = await user.send("/api/host/v1/activity?"+mixed,{
      headers:{"x-norn-session":me.sessionPin,"x-norn-revision":me.revision},
    })
    expect(response.status).toBe(403)
    await host.close()
    host = await start()
    const reopened = await login(host,"second")
    expect((await reopened.profile()).workHome).toBe(enabled ? "@inbox" : "")
  } finally {
    await host.close()
    await rm(home,{recursive:true,force:true})
  }
},60000)
