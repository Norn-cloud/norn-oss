import { isDeepStrictEqual } from "node:util"
import { join } from "node:path"
import { composePanes, pinnedPanes, spaceShortcuts, type PaneContext } from "./studio-dynamic-panes.ts"
import { openPinnedArtifacts } from "./studio-pinned-crdt.ts"
import { PinnedArtifact, type Pin } from "../exact/studio-pinned-artifact.ts"

type RoomGrant = Pick<PaneContext,"bindings"|"thread"|"space"|"actions"> & { edit:boolean; publish:boolean }
export type RoomAccess = (actor:string,pin:Pin)=>RoomGrant | null
type RequestContext = Pick<PaneContext,"reader"|"roles"|"actor"> & {
  views:()=>Promise<Pick<PaneContext,"catalog"|"pages">>
  current:()=>Promise<boolean>
}
const reply = (value:unknown,status=200)=>Response.json(value,{status,headers:{"cache-control":"no-store"}})
const denied = ()=>reply({status:"unavailable"},403)

export function studioRooms(home:string,access:RoomAccess) {
  const shortcuts = spaceShortcuts()
  const pins = openPinnedArtifacts(join(home,"room-pins.sqlite"),(actor,pin,permission)=>{
    const grant = access(actor,pin)
    return !!grant && (permission==="read" || grant[permission]===true)
  })
  async function handle(request:Request,endpoint:string,body:Uint8Array | undefined,context:RequestContext) {
    const route = /^\/v1\/rooms\/([\w.-]+)\/pins\/([\w.-]+)\/(draft|published|panes|shortcuts|preview|note)$/.exec(endpoint)
    if (!route || !["GET","POST"].includes(request.method)) return denied()
    const {actor,reader} = context
    const {orgId,environmentId} = reader
    const pin = {orgId,environmentId,room:route[1]!,pin:route[2]!}
    const grant = structuredClone(access(actor,pin))
    if (!grant || !await context.current()) return denied()
    const current = ()=>isDeepStrictEqual(grant,access(actor,pin))
    if (!current()) return denied()
    const service = pins.connect(actor,pin)
    const type = request.headers.get("content-type")
    const action = route[3]
    if (action==="draft") {
      if (!grant.edit) return denied()
      if (body && type!=="application/octet-stream") return denied()
      const after = new URL(request.url).searchParams.get("after")
      if (!body && after!==null && after===String(service.sync().sessionSeq)) {
        await new Promise<void>(resolve=>{
          const finish = ()=>{
            clearTimeout(timer)
            request.signal.removeEventListener("abort",finish)
            stop()
            resolve()
          }
          const stop = service.subscribe(finish)
          const timer = setTimeout(finish,20000)
          request.signal.addEventListener("abort",finish,{once:true})
          if (request.signal.aborted) finish()
        })
        if (request.signal.aborted || !await context.current() || !current()) return denied()
      }
      const state = body ? service.update([body]) : service.sync()
      return new Response(state.bytes ? Uint8Array.from(state.bytes) : null,{headers:{
        "content-type":"application/octet-stream","cache-control":"no-store",
        "x-norn-pin-revision":String(state.revision),"x-norn-pin-sequence":String(state.sessionSeq),
      }})
    }
    if (body && type!=="application/json") return denied()
    const input = body ? JSON.parse(new TextDecoder("utf-8",{fatal:true}).decode(body)) : null
    if (action==="note") {
      const state = service.sync()
      const doc = new PinnedArtifact(pin,state.bytes ? [state.bytes] : [])
      const note = doc.projection().note
      if (!input) return reply({note,sequence:state.sessionSeq,revision:state.revision})
      if (!grant.publish || input.sequence!==state.sessionSeq || input.revision!==state.revision ||
          typeof input.note!=="string" || !input.note.trim() || input.note.length>4096) return denied()
      const update = doc.edit(0,note.length,input.note)
      const {sessionSeq,projection} = service.update([update])
      const saved = service.publish({operation:crypto.randomUUID(),expectedRevision:state.revision,sessionSeq,projection})
      return reply({receipt:saved.sealDigest})
    }
    if (action==="published") {
      if (!body) return reply(service.published())
      if (!grant.publish || Object.keys(input).sort().join()!=="expectedRevision,operation,projection,sessionSeq") return denied()
      return reply(service.publish(input))
    }
    const plan = action==="panes" && !body ? pinnedPanes(service.published()?.projectedState ?? {}) : input?.code
    const thread = action==="panes" && plan===pinnedPanes({})
    const views = thread ? {pages:[]} : await context.views()
    if (!current() || !await context.current()) return denied()
    const pane = {...views,...grant,orgId,environmentId,reader,actor,roles:context.roles,room:pin.room,current}
    if (action==="shortcuts" && !body) return reply(shortcuts.list(pane))
    if (action==="panes" && !body) {
      const result = await composePanes(pane,plan,new URL(request.url).searchParams.get("narrow")==="1")
      if (!await context.current() || !current()) return denied()
      return reply(result)
    }
    if (!input || typeof input.code!=="string") return denied()
    if (action==="preview") return reply(shortcuts.open(pane,input.code))
    if (action!=="panes" || typeof input.narrow!=="boolean" || !["A","B"].includes(input.selected)) return denied()
    const result = await composePanes(pane,input.code,input.narrow,input.selected)
    if (!await context.current() || !current()) return denied()
    shortcuts.visit(pane,input.code)
    return reply({...result,shortcuts:shortcuts.list(pane)})
  }
  return {handle,connect:pins.connect,close:pins.close}
}
