import { randomBytes } from "node:crypto"
import type { OperationsHostUser, OperationsWorkspace } from "./operations-host.ts"
import type { StudioSession } from "./studio-session.ts"

import { installedAction } from "../exact/installed.ts"
import type { Send } from "../exact/work-session.ts"
import { roomPrefix, type RoomDirectory } from "./studio-rooms-host.ts"
import type { RoomAccess } from "./studio-room-host.ts"

const cookie = "norn_sample"
const token = () => randomBytes(32).toString("base64url")
const lifetime = 8 * 60 * 60
const reply = (value: unknown, status = 200, id?: string) => Response.json(value, {
  status, headers: {
    "cache-control": "no-store", "cross-origin-resource-policy": "same-origin",
    ...(id === undefined ? {} : { "set-cookie": cookie + "=" + id + "; HttpOnly; SameSite=Strict; Path=/; Max-Age=" + (id ? lifetime : 0) }),
  },
})

export function sampleSessions(users: Map<string, OperationsHostUser>, workspaces: Map<string, OperationsWorkspace>) {
  const sessions = new Map<string, StudioSession & { expires: number }>()
  const key = (request: Request) => request.headers.get("cookie")?.split(";").map(item => item.trim())
    .find(item => item.startsWith(cookie + "="))?.slice(cookie.length + 1) ?? ""
  const read = (request: Request) => {
    const session = sessions.get(key(request))
    return session && session.expires > Date.now() ? session : null
  }
  function handle(request: Request, path: string) {
    const post = request.method === "POST"
    const enter = /^\/api\/demo\/actors\/([a-z0-9-]+)$/.exec(path)
    if (enter && post) {
      const person = users.get(enter[1]!)
      if (!person || request.headers.get("content-type") !== "application/json") return reply({}, 404)
      sessions.delete(key(request))
      for (const [id, session] of sessions) if (session.expires <= Date.now()) sessions.delete(id)
      if (sessions.size >= 128) return reply({}, 429)
      const id = token()
      sessions.set(id, {
        user: { id: person.id, name: person.name, email: person.id + "@example.org" },
        organization: null, environmentId: null, pin: token(), amr: "password", expires: Date.now() + lifetime * 1000,
      })
      return reply({ success: true }, 200, id)
    }
    const session = read(request)
    if (!session) return null
    const person = users.get(session.user.id)!
    const assigned = (id: string) => Object.hasOwn(person.workspaceRoles, id) || workspaces.get(id)?.studio?.members.includes(person.id)
    if (request.method === "GET" && path === "/api/workspaces")
      return reply({ workspaces: [...workspaces.values()].filter(item => assigned(item.id)).map(item =>
        ({ id: item.id, name: item.name, practice: item.practice, managed:!!item.studio, active: item.id === session.organization?.id })) })
    const activate = /^\/api\/workspaces\/([^/]+)\/activate$/.exec(path)
    if (!post || (!activate && path !== "/api/auth/sign-out")) return null
    if (request.headers.get("x-norn-session") !== session.pin) return reply({ status: "stale" }, 409)
    if (!activate) {
      sessions.delete(key(request))
      return reply({ success: true }, 200, "")
    }
    const next = workspaces.get(activate[1]!)
    if (!next || !assigned(next.id)) return reply({}, 404)
    session.organization = { id: next.id, name: next.name, role: "member" }
    session.environmentId = next.environmentId
    session.pin = token()
    return reply({ activeOrganizationId: next.id })
  }
  return { handle, read, clear: () => sessions.clear() }
}

const member = {spaces:["team"],memberships:["operations"],writers:["operations"]}
const requester = {...member,requests:["desk"],audience:["news"],voters:["news"]}
export const sampleRooms:RoomDirectory = {
  sam:requester,alex:requester,
  kim:{...member,desks:["desk"],publishers:["news"],steward:true},
}

export const sampleTopics = {
  plan:roomPrefix("sam")+"handoff",coverage:roomPrefix("kim")+"coverage",
  roster:roomPrefix("sam")+"check",evidence:roomPrefix("kim")+"archive",
}
export const samplePin = {orgId:"collaboration",environmentId:"local",room:"operations",pin:"brief"}
export const sampleAccess:RoomAccess = (actor,pin)=>{
  if (pin.orgId!==samplePin.orgId || pin.environmentId!==samplePin.environmentId ||
      pin.room!==samplePin.room || pin.pin!==samplePin.pin || !actor.startsWith("user:") ||
      !sampleRooms[actor.slice(5)]?.writers?.includes(pin.room)) return null
  return {space:"team",thread:"Shift plan",actions:[],edit:true,publish:true,
    bindings:["list","gallery"].map(id=>({id,page:id,index:0,view:"planning.coverage"}))}
}

export function sampleViews(definition:string) {
  const page = {definition,source:"planning.ScheduleEntry",accent:"indigo"}
  return [
    {...page,id:"list",title:"Staffing",widgets:[{kind:"chart",view:"planning.coverage",label:"period",value:"slots"}]},
    {...page,id:"gallery",title:"Stations",widgets:[{kind:"gallery",view:"planning.coverage",title:"period",image:"station"}]},
  ]
}

export type SampleSend = (user:string,rooms:boolean)=>Send
export async function seedCollaboration(send:SampleSend) {
  async function commit(user:string,action:string,ids:Record<string,string>,input:Parameters<typeof installedAction>[3]) {
    const key = ["sample",user,action,...Object.values(ids)].join("-")
    const result = await installedAction(send(user,action.startsWith("rooms.")),action,ids,input,key)
    if (result.kind!=="committed") throw Error("Could not seed "+action+" ("+result.code+")")
  }
  await commit("kim","rooms.create_space",{space:"team"},{id:"team",title:"Operations"})
  for (const [room,mode,title] of [
    ["operations","room","Operations Room"],["desk","helpdesk","Staff Helpdesk"],["news","broadcast","Announcements"],
  ] as const) await commit("kim","rooms.create_room",{space:"team",room},{id:room,title,mode})
  const tomorrow = new Date(Date.now()+86_400_000).toISOString()
  for (const [user,room,key,title,attention] of [
    ["sam","operations","handoff","Review the shift handoff","inbox"],
    ["kim","operations","coverage","Arrange afternoon coverage","working"],
    ["sam","operations","check","Check tomorrow’s roster","snoozed"],
    ["kim","operations","archive","Archive last week’s notes","settled"],
    ["sam","desk","badge","Replace my access badge","inbox"],
    ["alex","desk","locker","Reset my locker code","inbox"],
    ["kim","news","hours","New opening hours start Monday","inbox"],
  ] as const) {
    const thread = roomPrefix(user)+key
    await commit(user,"rooms.post",{room,thread},{id:thread,title})
    if (attention!=="inbox") for (const reader of Object.keys(sampleRooms))
      await commit(reader,"rooms.mark",{thread,state:roomPrefix(reader)+key},{attention,important_pin:false,
        snooze_until:attention==="snoozed" ? tomorrow : null})
  }
  for (const [owner,key,user,body] of [
    ["kim","archive","kim","I’ve attached last week’s intake log. Select the extracted count to see where it came from."],
    ["sam","check","sam","Which handoff time works for tomorrow? Vote below and check the handoff list."],
    ["kim","coverage","kim","The morning desk is covered. We still need someone for dispatch."],
    ["kim","hours","kim","The front desk will open at 08:00 from Monday. Please check the new roster."],
    ["sam","badge","sam","The reader no longer recognizes my badge. Can I pick up a replacement before the afternoon shift?"],
    ["sam","badge","kim","Yes. Bring the old badge to the front desk after noon and we’ll exchange it."],
    ["alex","locker","alex","My locker won’t open. Please reset the code before my next shift."],
    ["sam","handoff","kim","The afternoon team needs one more person. Check the plan before confirming."],
  ] as const) await commit(user,"rooms.reply",{thread:roomPrefix(owner)+key,entry:roomPrefix(user)+"note-"+key},{body})
  for (const [period,station,slots] of [["Morning","Reception",4],["Afternoon","Dispatch",3]] as const)
    await commit("sam","planning.schedule",{shift:period.toLowerCase()},{period,station,slots})
  const receivable = "order-24"
  await commit("sam","receivables.open_receivable",{receivable},
    {order_ref:receivable,customer:"Dispatch",account_ref:"desk-1",currency:"USD",amount_minor:24000})
  await commit("sam","receivables.record_report",{receivable,report:"report-24"},
    {report_code:"report-24",reported_minor:24000,report_reference:"deposit-24"})
}
