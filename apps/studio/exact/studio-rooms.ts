import { installedAction } from "./installed.ts"
import { choice, navigation, type Applet } from "./navigation.ts"
import { roomKinds, queues, queuePage, roomPage, type Room, type RoomIndex } from "./studio-rooms-model.ts"
import { record, currentWork, readRows, workRequest, type Send } from "./work-session.ts"
import type { CellRow, WorkAdapter } from "./work-items.ts"

type Active = Awaited<ReturnType<typeof currentWork>>
const pageSize = 20

function field(row: CellRow,key:string) {
  const value = row.values[key]
  if (typeof value !== "string" || !value.trim()) throw Error("Incomplete room record")
  return value
}

function collection(send:Send,active:Active) {
  const {read} = workRequest(send,active)
  return async (kind:string,filter?:{property:string;value:string}) => {
    const {rows,incomplete} = await readRows(read,active.org+"/"+active.env,"rooms."+kind,undefined,true,filter)
    if (incomplete) throw Error("Incomplete rooms")
    return rows
  }
}

export async function roomIndex(send:Send,active:Active):Promise<RoomIndex | undefined> {
  if (!active.rooms) return
  const {grants} = active.rooms
  const list = collection(send,active)
  const [catalog,channels] = await Promise.all([list("Space"),list("Room")])
  const spaces = catalog.map(row=>({id:row.id,title:field(row,"label")}))
  const rooms = channels.map((row):Room=>{
    const {id} = row
    const mode = field(row,"mode")
    const space = field(row,"space_id")
    if ((mode!=="room" && mode!=="helpdesk" && mode!=="broadcast") ||
        field(row,"room_id")!==id || !/^[a-z][a-z0-9-]{0,47}$/.test(id)) throw Error("Invalid room")
    const desk = mode==="helpdesk" && !!grants.room_desks?.includes(id)
    const post = !!(mode==="room" ? grants.room_writers : mode==="helpdesk" ? grants.room_requests : grants.room_publishers)?.includes(id)
    return {id,title:field(row,"label"),mode,space,desk,post,reply:post || desk,vote:mode==="broadcast" && !!grants.room_voters?.includes(id)}
  })
  const live = active.rooms.live
  if (live) rooms.sort((a,b)=>Number(b.id===live)-Number(a.id===live))
  return {spaces,rooms}
}

function ordered(a:{at:string;id:string},b:{at:string;id:string}) {
  if (a.at!==b.at) return a.at>b.at ? -1 : 1
  return a.id<b.id ? -1 : a.id>b.id ? 1 : 0
}

export function threadActivity(raw:unknown,thread:string) {
  if (!record(raw) || !Array.isArray(raw.entries)) throw Error("Invalid activity")
  return raw.entries.map((entry,index)=>{
    if (!record(entry) || entry.id!==thread || entry.objectType!=="rooms.WorkThread" || typeof entry.day!=="string")
      throw Error("Activity outside thread")
    const event = {id:String(index),amount:"",at:entry.day,by:""}
    if (entry.partial===true) return {...event,label:"Thread activity",value:"Details withheld"}
    const change = entry.change
    if (!record(change) || !Array.isArray(change.actions) || (change.kind!=="created" && change.kind!=="changed"))
      throw Error("Invalid thread activity")
    const label = change.kind==="created" ? "Thread opened" : "Thread updated"
    if (change.attribution==="none") return {...event,label,value:"No attribution recorded"}
    if (change.attribution==="unclear") return {...event,label,value:"Attribution uncertain"}
    if (change.attribution!=="recorded") throw Error("Unknown attribution")
    const actors = change.actions.map(action=>{
      if (!record(action) || typeof action.actor!=="string") throw Error("Invalid actor")
      return action.actor.replace(/^user:/,"")
    })
    return {...event,label,value:"",by:actors.join(", ")}
  })
}

export type RoomQuery = [pin:string,page:string,selected:string,start:number,attention?:string]

export async function roomInbox(send:Send,adapters:readonly WorkAdapter[],...query:RoomQuery) {
  const [pin,page,requested,start,attention] = query
  const active = await currentWork(send,adapters,pin)
  const index = await roomIndex(send,active)
  const room = index?.rooms.find(r=>roomPage(r.id)===page)
  const queue = page==="@inbox" ? attention ?? "inbox" : queues.find(q=>queuePage(q)===page)
  if (!index || (!room && !queue) || !Number.isSafeInteger(start) || start<0) throw Error("Unavailable room")
  const list = collection(send,active)
  const filter = room ? {property:"room_id",value:room.id} : undefined
  const [threads,states] = await Promise.all([list("WorkThread",filter),list("TriageState",filter)])
  const personal = new Map(states.map(row=>[field(row,"thread_id"),row]))
  const channels = new Map(index.rooms.map(r=>[r.id,r]))
  const now = Date.now()
  const disclosed = threads.map(row=>{
    const channel = channels.get(field(row,"room_id"))
    if (!channel || row.id!==field(row,"thread_id") || channel.mode!==field(row,"mode") || (room && channel!==room))
      throw Error("Thread outside room")
    const state = personal.get(row.id)
    if (state && field(state,"reader_id")!==active.actor) throw Error("Wrong reader")
    const shared = field(row,"attention")
    const source = channel.desk || shared==="settled" ? row : state ?? row
    const lane = field(source,"attention")
    if (!queues.some(q=>q===lane)) throw Error("Invalid attention state")
    const until = lane==="snoozed" ? field(source,"snooze_until") : ""
    if (until && !Number.isFinite(Date.parse(until))) throw Error("Invalid snooze time")
    const attention = until && Date.parse(until)<=now ? "inbox" : lane
    return {id:row.id,title:field(row,"title"),room:channel.title,page:roomPage(channel.id),at:field(row,"updated_at"),
      attention,until:attention==="snoozed" ? until : "",canTriage:channel.desk || shared!=="settled",important:source.values.important_pin===true,mark:state?.id ?? "",desk:channel.desk,
      reply:channel.reply,vote:channel.vote}
  })
  const live = active.rooms?.live
  const topics = active.rooms?.topics
  const featured = live ? roomPage(live) : ""
  const orderedThreads = disclosed.filter(thread=>!queue || queue==="all" || thread.attention===queue).sort((a,b)=>Number(b.important)-Number(a.important) || ordered(a,b))
  if (attention && attention!=="all" && !queues.some(q=>q===attention)) throw Error("Unknown thread filter")
  const visible = room && attention && attention!=="all" ? orderedThreads.filter(t=>t.attention===attention) : orderedThreads
  const offset = Math.min(start,Math.max(0,Math.ceil(visible.length/pageSize)-1)*pageSize)
  const rows = visible.slice(offset,offset+pageSize)
  const selected = requested || (room && attention ? (rows.find(t=>t.attention==="inbox") ?? rows[0])?.id : "") || ""
  const focus = room && room.id===live && topics ? Object.entries(topics).find(([,id])=>id===selected)?.[0] ?? "" : ""
  const favorites:Applet[] = []
  if (page==="@inbox") {
    const count = disclosed.filter(thread=>thread.attention==="inbox").length
    favorites.push({id:"inbox",label:"Inbox",icon:"inbox",tone:"indigo",badge:count ? String(count) : "",
      pages:[choice("Action Inbox","inbox","indigo","Inbox","@inbox")]})
    if (topics) for (const [id,label,icon,tone,thread] of [
      ["artifacts","Artifacts","layers","emerald",topics.plan],
      ["agents","Agents","connections","violet",topics.coverage],
    ] as const) {
      if (disclosed.some(row=>row.page===featured && row.id===thread))
        favorites.push({id,label,icon,tone,pages:[choice(label,icon,tone,label,"@thread:"+thread)]})
    }
  }
  const detail = selected ? orderedThreads.filter(t=>t.id===selected) : []
  if (selected && (!room || !detail.length)) throw Error("Unavailable thread")
  const entries = selected ? (await list("ThreadEntry",{property:"thread_id",value:selected})).map(row=>{
    if (field(row,"thread_id")!==selected || field(row,"room_id")!==room?.id) throw Error("Entry outside thread")
    return {id:row.id,body:field(row,"body"),author:field(row,"author_id").replace(/^user:/,""),at:field(row,"posted_at")}
  }).sort(ordered).reverse() : []
  const activity = selected ? await workRequest(send,active).read("/v1/activity?objectType=rooms.WorkThread&id="+encodeURIComponent(selected)+"&limit=5")
    .then(body=>threadActivity(JSON.parse(body),selected)).catch(()=>undefined) : []
  await currentWork(send,adapters,pin)
  return {live:!!room && active.rooms?.live===room.id,key:crypto.randomUUID(),activity:activity ?? [],historyAvailable:!!activity,title:room?.title ?? "Threads",icon:room ? roomKinds[room.mode].icon : "",
    focus,featured,favorites:navigation(...favorites).pins,room:room?.id ?? "",post:room?.post ?? false,detail,entries,
    rows,total:visible.length,
    previous:Math.max(0,offset-pageSize),start:offset,next:offset+pageSize}
}

export type RoomMutation = [pin:string,page:string,selected:string,operation:string,value:string,key:string]

export async function roomAction(send:Send,adapters:readonly WorkAdapter[],...args:RoomMutation) {
  const [pin,page,selected,operation,value,key] = args
  const active = await currentWork(send,adapters,pin)
  if (!active.rooms || !/^[a-f0-9-]{36}$/.test(key)) throw Error("Invalid room operation")
  const current = await roomInbox(send,adapters,pin,page,selected,0)
  const thread = current.detail[0]
  const id = active.rooms.prefix+key
  const {request} = workRequest(send,active)
  const submit = (action:string,ids:Record<string,string>,input:Record<string,string|boolean|null>) =>
    installedAction(request,"rooms."+action,ids,input,key)
  let result
  if (operation==="post" && !selected && current.post && value.trim())
    result=await submit("post",{room:current.room,thread:id},{id,title:value.trim()})
  else if (operation==="reply" && thread?.reply && value.trim())
    result=await submit("reply",{thread:selected,entry:id},{body:value.trim()})
  else if (operation==="vote" && thread?.vote && ["yes","no"].includes(value))
    result=await submit("vote",{thread:selected,vote:id},{support:value==="yes"})
  else if (thread?.canTriage && ((operation==="triage" && queues.some(q=>q===value)) ||
      (operation==="pin" && (value==="yes" || value==="no")))) {
    const attention = operation==="pin" ? thread.attention : value
    const input={attention,important_pin:operation==="pin" ? value==="yes" : thread.important,
      snooze_until:attention==="snoozed" ? thread.until || new Date(Date.now()+86400000).toISOString() : null}
    result=thread.desk ? await submit("queue",{thread:selected},input)
      : thread.mark ? await submit("change",{state:thread.mark},input)
      : await submit("mark",{thread:selected,state:id},input)
  } else throw Error("Unavailable room action")
  await currentWork(send,adapters,pin)
  return result.kind==="committed" ? {ok:true,message:"Saved",receipt:result.receipt}
    : {ok:false,message:result.kind==="unknown" ? "No receipt confirmed. Refresh before retrying." : "This change was refused.",receipt:""}
}
