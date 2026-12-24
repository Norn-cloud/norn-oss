import { expect, test } from "bun:test"
import { mkdir, mkdtemp, rm } from "node:fs/promises"
import { homedir } from "node:os"
import { join } from "node:path"
import { adapters } from "../exact/operations.ts"
import { roomChange, roomLive, roomPane } from "../exact/studio-assembly.ts"
import { roomInbox } from "../exact/studio-rooms.ts"
import { workDirectory } from "../exact/studio-work-stream.ts"
import { prepareStep } from "../exact/work-actions.ts"
import { workSession, type Send } from "../exact/work-session.ts"

const launcher = join(process.env.EXACT_WORK_OUTPUT ?? join(import.meta.dir,"../dist/work"),"work.js")
const origin = "http://127.0.0.1:8791"

async function enter(id:string,workspace="collaboration") {
  let cookie = ""
  const send:Send = async (path,init)=>{
    const response = await fetch(origin+path,{...init,headers:{origin,cookie,...init.headers}})
    cookie = response.headers.get("set-cookie")?.split(";")[0] ?? cookie
    return response
  }
  const profile = async ()=>(await send("/api/me",{})).json()
  expect((await send("/api/demo/actors/"+id,{method:"POST",headers:{"content-type":"application/json"},body:"{}"})).ok).toBe(true)
  expect((await send("/api/workspaces/"+workspace+"/activate",{method:"POST",
    headers:{"x-norn-session":(await profile()).sessionPin}})).ok).toBe(true)
  const session = workSession(await profile(),adapters)
  const args = [send,adapters,session.pin,"operations"] as const
  return {session,send,read:(page:string,lane="all")=>roomInbox(send,adapters,session.pin,page,"",0,lane),
    stream:()=>roomLive(...args),pane:(mode:string)=>roomPane(...args,mode),
    change:(op:string,value:string,version:number,key:string)=>roomChange(...args,op,value,version,key)}
}

test("packaged Exact Work serves a signed collaboration workspace and keeps requester threads private",async ()=>{
  const root = join(homedir(),".cache","agent-scratch")
  await mkdir(root,{recursive:true})
  const home = await mkdtemp(join(root,"studio-assembly-"))
  const child = Bun.spawn([process.execPath,launcher,"demo",join(home,"data")],{env:{HOME:home,PATH:home},stdout:"pipe",stderr:"pipe"})
  try {
    let output = ""
    for await (const chunk of child.stdout) {
      output+=new TextDecoder().decode(chunk)
      if (output.includes(origin)) break
    }
    if (!output.includes(origin)) throw Error(await new Response(child.stderr).text())
    const html = await (await fetch(origin)).text()
    const script = html.match(/src="[^"]*?(app-[\w-]+\.js)"/)?.[1]
    expect(script).toBeDefined()
    expect(await (await fetch(origin+"/"+script)).text()).toContain("roomChange")
    expect((await fetch(origin+"/shift-log.svg")).ok).toBe(true)
    const requester = await enter("sam")
    const staff = await enter("kim")
    const other = await enter("alex")
    expect((await enter("sam","practice")).session.rooms).toBeUndefined()
    const desk = async (account:typeof staff)=>(await account.read("room--desk")).rows.map(r=>r.title)
    expect(await desk(requester)).toEqual(["Replace my access badge"])
    expect(await desk(other)).toEqual(["Reset my locker code"])
    expect(await desk(staff)).toHaveLength(2)
    const badge = await requester.read("room--desk")
    expect(badge.icon).toBe("help")
    expect(badge.entries.map(entry=>entry.author)).toEqual(["sam","kim"])
    const room = await requester.read("room--operations")
    expect(room.icon).toBe("people")
    const inbox = await requester.read("@inbox","inbox")
    const [home,artifacts,agents] = inbox.favorites
    expect(home).toMatchObject({home:"@inbox",badge:String(inbox.total)})
    expect(artifacts?.home).toBe("@thread:"+room.rows.find(row=>row.attention==="inbox")!.id)
    expect(agents?.home).toBe("@thread:"+room.rows.find(row=>row.attention==="working")!.id)
    expect(badge.focus).toBe("")
    const all = await requester.read("@inbox")
    expect(all.total).toBeGreaterThan(inbox.total)
    expect(all.favorites).toEqual(inbox.favorites)
    expect(room.detail[0]?.attention).toBe("inbox")
    for (const [lane,focus] of Object.entries({inbox:"plan",working:"coverage",snoozed:"roster",settled:"evidence"})) {
      const queue = await requester.read("queue--"+lane)
      expect(queue.total).toBeGreaterThan(0)
      expect((await requester.read("@inbox",lane)).rows).toEqual(queue.rows)
      const filtered = await requester.read("room--operations",lane)
      expect(filtered.focus).toBe(focus)
      expect(filtered.rows.map(row=>row.attention)).toEqual([lane])
      expect(filtered.detail[0]?.id).toBe(filtered.rows[0]?.id)
    }
    expect((await requester.read("room--news")).rows[0]?.vote).toBe(true)
    const initial = await requester.stream()
    expect(initial.author).toContain(" via ")
    expect(initial.expires).toBeGreaterThan(Date.now())
    expect(initial.evidence.boxes[0].quote).toBe("24")
    await requester.change("coverage","approve",initial.request.version,initial.stamp)
    const covered = await staff.stream()
    expect(covered.request.verdict).toBe("approve")
    expect(covered.decision.canDecide).toBe(true)
    await expect(staff.change("coverage","decline",initial.request.version,covered.stamp)).rejects.toThrow()
    await requester.change("vote","early",initial.poll.version,initial.stamp)
    const poll = (await staff.stream()).poll
    expect(poll.total).toBe(1)
    expect(poll.options[0].count).toBe(1)
    await expect(requester.change("vote","late",initial.poll.version,initial.stamp)).rejects.toThrow()
    await requester.change("decide","approve",initial.decision.version,initial.stamp)
    expect((await staff.stream()).decision.receipt).toBeTruthy()
    await requester.change("publish","New handoff",initial.sequence,String(initial.revision))
    expect((await staff.stream()).note).toBe("New handoff")
    await expect(staff.change("publish","Stale",initial.sequence,String(initial.revision))).rejects.toThrow()
    expect((await requester.pane("compare")).right).toHaveLength(2)
    const review = await requester.change("inspect","",0,initial.fork)
    expect(review.changes[0].description).toContain("Evening")
    expect((await requester.change("merge",review.digest,0,initial.fork)).receipt).toStartWith("sha256:")
    expect((await requester.pane("list")).left).toHaveLength(3)
    await requester.change("fork","",0,initial.stamp)
    await requester.change("discard","",0,(await requester.stream()).fork)
    expect((await requester.stream()).fork).toBe("")
    const args = [requester.send,adapters,"receivables",requester.session.pin] as const
    const hit = (await workDirectory(...args,"Request evidence @Dispatch",true)).matches[0]!
    expect((await prepareStep(...args,hit.id,hit.step,{value:"",answers:[]},hit.stamp)).status).toBe("ready")
  } finally {
    child.kill("SIGTERM")
    await child.exited
    await rm(home,{recursive:true,force:true})
  }
},120000)
