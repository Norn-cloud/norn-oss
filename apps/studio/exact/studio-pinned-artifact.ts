import { LoroDoc } from "loro-crdt/base64"
import { readDocument } from "../src/lib/exact.ts"
import type { Send } from "./work-session.ts"
import { viewWidget, type ViewWidget } from "./view-widgets.ts"

export type Pin = { orgId:string; environmentId:string; room:string; pin:string }
export type Selection = { table?:string; gallery?:string; comparison?:[string,string] }
export type Projection = Selection & { note:string }
export const snapshotLimit = 4 * 1024 * 1024
export const identifier = (value:unknown):value is string =>
  typeof value === "string" && /^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/.test(value)

export function resourceKey(pin:Pin) {
  const keys = [pin.orgId,pin.environmentId,pin.room,pin.pin]
  if (!keys.every(identifier)) throw Error("Invalid pin")
  return keys.join("~")
}

function checkChoice(key:string, value:unknown) {
  if ((key==="table" || key==="gallery") && identifier(value)) return
  if (key==="comparison" && Array.isArray(value) && value.length===2 &&
      value.every(identifier) && value[0]!==value[1]) return
  throw Error("Invalid pin selection")
}

export class PinnedArtifact {
  readonly key:string
  #doc = new LoroDoc()

  constructor(pin:Pin, updates:readonly Uint8Array[] = []) {
    this.key = resourceKey(pin)
    if (updates.length) this.merge(updates)
  }

  edit(at:number, remove:number, insert:string, selection:Selection = {}) {
    const choices = Object.entries(selection)
    for (const [key,value] of choices) checkChoice(key,value)
    const note = this.#doc.getText("note~"+this.key)
    if (!Number.isSafeInteger(at) || !Number.isSafeInteger(remove) || at<0 || remove<0 ||
        at+remove>note.length || typeof insert!=="string") throw Error("Invalid note edit")
    if (remove) note.delete(at,remove)
    if (insert) note.insert(at,insert)
    for (const [key,value] of choices) this.#doc.getMap("views~"+this.key).set(key,value)
    this.#doc.commit()
    return this.#doc.export({mode:"update"})
  }

  merge(updates:readonly Uint8Array[]) {
    if (updates.length>64 || updates.reduce((n,b)=>n+b.byteLength,0)>2*snapshotLimit ||
        updates.some(b=>!(b instanceof Uint8Array) || !b.length || b.byteLength>snapshotLimit))
      throw Error("Pin update limit exceeded")
    const next = this.#doc.fork()
    const {pending} = next.importBatch([...updates])
    if (pending?.size || next.isShallow()) throw Error("Missing pin history")
    for (const change of next.exportJsonUpdates().changes) {
      if (change.msg!==null) throw Error("Unexpected pin metadata")
      for (const {container,content} of change.ops) {
        if (container==="cid:root-note~"+this.key+":Text" &&
            (content.type==="insert" || content.type==="delete")) continue
        if (container!=="cid:root-views~"+this.key+":Map" || content.type!=="insert" ||
            !("key" in content) || !("value" in content)) throw Error("Unexpected pin operation")
        checkChoice(content.key,content.value)
      }
    }
    const rebuilt = new LoroDoc()
    const history = next.export({mode:"update"})
    if (rebuilt.import(history).pending?.size) throw Error("Missing pin history")
    if (rebuilt.export({mode:"snapshot"}).byteLength>snapshotLimit) throw Error("Pin snapshot limit exceeded")
    this.#doc = rebuilt
    return this.projection()
  }

  projection():Projection {
    const views = this.#doc.getMap("views~"+this.key).toJSON()
    const state = { ...views, note:this.#doc.getText("note~"+this.key).toString() }
    return Object.fromEntries(Object.entries(state).sort(([a],[b])=>a<b ? -1 : 1)) as Projection
  }

  snapshot() {
    const state = this.projection()
    return {state,bytes:this.#doc.export({mode:"snapshot"}),vector:this.#doc.version().toJSON()}
  }
}

export type Reader = Pick<Pin,"orgId"|"environmentId"> & { session:string; revision:string; send:Send }
export type Tile = { status:"available"; value:string; snapshot:number } | { status:"stale"|"unavailable" }

export function pinSession(reader:Reader,pin:Pin) {
  if (reader.orgId!==pin.orgId || reader.environmentId!==pin.environmentId || !reader.session || !reader.revision)
    throw Error("Pin outside workspace")
  const replica = new PinnedArtifact(pin)
  const query = new URLSearchParams({orgId:pin.orgId,environmentId:pin.environmentId})
  const base = "/api/host/v1/rooms/"+pin.room+"/pins/"+pin.pin+"/"
  const headers = {"x-norn-session":reader.session,"x-norn-revision":reader.revision}
  let sessionSeq = 0
  let revision = 0
  async function sync(update?:Uint8Array,wait?:AbortSignal) {
    const path = base+"draft?"+query+(wait ? "&after="+sessionSeq : "")
    const response = await reader.send(path,{method:update ? "POST" : "GET",cache:"no-store",redirect:"error",
      credentials:"same-origin",headers:{...headers,"content-type":"application/octet-stream"},
      ...(update ? {body:Uint8Array.from(update)} : {}),...(wait ? {signal:wait} : {})})
    if (!response.ok) throw Error("Pin sync unavailable")
    const sequence = Number(response.headers.get("x-norn-pin-sequence") ?? -1)
    const published = Number(response.headers.get("x-norn-pin-revision") ?? -1)
    const bytes = new Uint8Array(await response.arrayBuffer())
    if (!Number.isSafeInteger(sequence) || sequence<0 || !Number.isSafeInteger(published) || published<0 ||
        !!bytes.length!==(sequence>0)) throw Error("Invalid pin response")
    if (bytes.length && sequence>=sessionSeq) replica.merge([bytes])
    sessionSeq = Math.max(sessionSeq,sequence)
    revision = Math.max(revision,published)
    return {projection:replica.projection(),sessionSeq,expectedRevision:revision}
  }
  async function publish(operation:string,review:Awaited<ReturnType<typeof sync>>) {
    const response = await reader.send(base+"published?"+query,{method:"POST",cache:"no-store",redirect:"error",
      credentials:"same-origin",headers:{...headers,"content-type":"application/json"},body:JSON.stringify({...review,operation})})
    if (!response.ok) throw Error("Pin publication refused")
    return response.json()
  }
  return {replica,sync,publish}
}

type ViewAnswer = { viewId:string; snapshotVersion:number; rows:unknown[] }
type PinRead = { status:"available"; snapshot:number; rows:Map<string,string>[] } | { status:"stale"|"unavailable"|"denied" }

export async function readPinWidget(reader:Reader, admitted:ViewWidget):Promise<PinRead> {
  const unavailable = {status:"unavailable"} as const
  try {
    const widget = viewWidget(admitted)
    if (!reader.session || !reader.revision) return unavailable
    const columns = widget.kind==="metrics" ? widget.columns : widget.kind==="chart" ? [widget.label,widget.value] :
      widget.kind==="gallery" ? [widget.title,widget.subtitle,widget.image] : [widget.title,widget.start,widget.end,widget.group]
    const query = new URLSearchParams({orgId:reader.orgId,environmentId:reader.environmentId})
    const response = await reader.send("/api/host/v1/views/"+widget.view+"?"+query,{
      method:"GET",credentials:"same-origin",cache:"no-store",redirect:"error",
      headers:{"x-norn-session":reader.session,"x-norn-revision":reader.revision},
    })
    if (response.status===409) return {status:"stale"}
    if (response.status===401 || response.status===403) return {status:"denied"}
    if (!response.ok) return unavailable
    const {document:data,numbers} = readDocument<ViewAnswer>(await response.text(),"live")
    if (data.viewId!==widget.view || !Number.isSafeInteger(data.snapshotVersion) || data.snapshotVersion<0 ||
        !Array.isArray(data.rows) || data.rows.length>10000 || widget.kind==="metrics" && data.rows.length!==1) return unavailable
    const rows = data.rows.map((row,index)=>{
      const fields = new Map<string,string>()
      if (!row || typeof row!=="object" || Array.isArray(row)) throw Error("Invalid view row")
      for (const column of columns) {
        if (!column || !Object.hasOwn(row,column)) continue
        const raw = Reflect.get(row,column)
        const value = typeof raw==="number" ? numbers.get("/rows/"+index+"/"+column) : raw
        if (typeof value==="string" && (widget.kind!=="metrics" || /^-?(0|[1-9]\d*)(\.\d+)?$/.test(value)))
          fields.set(column,value)
      }
      return fields
    })
    return {status:"available",snapshot:data.snapshotVersion,rows}
  } catch { return unavailable }
}

export function pinTile(read:PinRead,column:string,expected?:number):Tile {
  if (read.status==="stale" || read.status==="available" && expected!==undefined && expected!==read.snapshot)
    return {status:"stale"}
  if (read.status==="available") {
    const value = read.rows[0]?.get(column)
    if (value!==undefined) return {status:"available",value,snapshot:read.snapshot}
  }
  return {status:"unavailable"}
}

export async function readPinTile(reader:Reader, admitted:ViewWidget, column:string, expected?:number):Promise<Tile> {
  if (admitted.kind!=="metrics" || !admitted.columns.includes(column)) return {status:"unavailable"}
  return pinTile(await readPinWidget(reader,admitted),column,expected)
}
