import { currentWork, workRequest, type Send } from "./work-session.ts"
import type { WorkAdapter } from "./work-items.ts"

async function connect(send:Send,adapters:readonly WorkAdapter[],pin:string,room:string) {
  const active = await currentWork(send,adapters,pin)
  if (active.rooms?.live!==room || !active.rooms.grants.room_memberships?.includes(room) ||
      !/^[a-z][a-z0-9-]{0,47}$/.test(room)) throw Error("Room unavailable")
  const {request} = workRequest(send,active)
  return async (path:string,body?:object)=>{
    const result = await request("/v1/rooms/"+room+"/"+path,body ? {
      method:"POST",headers:{"content-type":"application/json"},body:JSON.stringify(body),
    } : {method:"GET"})
    if (!result.ok) throw Error("Refresh the room before retrying")
    return result.json()
  }
}

export async function roomLive(send:Send,adapters:readonly WorkAdapter[],pin:string,room:string) {
  const call = await connect(send,adapters,pin,room)
  const [stream,note] = await Promise.all([call("stream"),call("pins/brief/note")])
  await currentWork(send,adapters,pin)
  return {...stream,...note,stamp:crypto.randomUUID(),lease:stream.expires>Date.now() ?
    "Leased until "+new Date(stream.expires).toISOString().slice(11,16)+" UTC" : "Lease expired"}
}

export async function roomPane(send:Send,adapters:readonly WorkAdapter[],pin:string,room:string,mode:string) {
  const call = await connect(send,adapters,pin,room)
  if (!["list","gallery","compare"].includes(mode)) throw Error("Invalid pane")
  const code = mode==="compare" ? 'root=Panes("Compare","list","gallery")' : 'root=Panes("Live","'+mode+'","")'
  const result = await call("pins/brief/panes",{code,narrow:false,selected:"A"})
  await currentWork(send,adapters,pin)
  function items(index:number) {
    return (result.panes[index]?.rows ?? []).map((row:Record<string,string>,i:number)=>({
      id:String(i),label:row.period,value:row.station ?? (row.slots==="1" ? "1 person" : row.slots+" people"),tone:"neutral",
    }))
  }
  const {leftTitle,rightTitle,delta} = result.props
  return {leftTitle,rightTitle,delta,left:items(0),right:items(1)}
}

export type RoomChange = [pin:string,room:string,op:string,value:string,version:number,key:string]
export async function roomChange(send:Send,adapters:readonly WorkAdapter[],...args:RoomChange) {
  const [pin,room,op,value,version,key] = args
  const call = await connect(send,adapters,pin,room)
  const result = op==="publish" ? await call("pins/brief/note",{note:value,sequence:version,revision:Number(key)})
    : await call("stream",{op,value,version,key})
  await currentWork(send,adapters,pin)
  return {message:result.message ?? "Pinned",receipt:result.receipt ?? "",digest:result.digest ?? "",changes:result.changes ?? []}
}
