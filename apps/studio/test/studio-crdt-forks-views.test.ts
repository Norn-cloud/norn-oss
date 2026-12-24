import { expect, test } from "bun:test"
import { createHash } from "node:crypto"
import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { LoroDoc } from "loro-crdt/base64"
import { PinnedArtifact, pinSession, readPinTile, snapshotLimit } from "../exact/studio-pinned-artifact.ts"
import { installedAction } from "../exact/installed.ts"
import { loroFrontier, openPinnedArtifacts } from "../scripts/studio-pinned-crdt.ts"
import { composePanes, difference, parsePanes, pinnedPanes, spaceShortcuts, type PaneContext } from "../scripts/studio-dynamic-panes.ts"
import { startLocalCell } from "../scripts/local-cell-process.ts"
import { createFork, cellHead, localReader } from "../scripts/studio-fork-workflow.ts"
import { cellWrites } from "../scripts/work-reveals.ts"
import { runOperationsHost } from "../scripts/operations-host.ts"
import { nativeCli } from "../scripts/native-cli.ts"

const pin = {orgId:"local",environmentId:"dev",room:"discussion",pin:"notes"}
const snapshot = (updates:Uint8Array[])=>new PinnedArtifact(pin,updates).snapshot()

test("human and bot edits converge across delivery order, retries, reconnect and restart",()=>{
  const dir = mkdtempSync(join(tmpdir(),"pins-"))
  const file = join(dir,"pins.sqlite")
  let enabled = true
  const open = ()=>openPinnedArtifacts(file,(actor,target,permission)=>enabled && target.room===pin.room &&
    (actor==="editor" || actor==="bot" && permission==="edit" || actor==="reader" && permission==="read"))
  let service = open()
  try {
    const human = new PinnedArtifact(pin)
    const bot = new PinnedArtifact(pin)
    const a = human.edit(0,0,"note",{table:"list"})
    const b = bot.edit(0,0,"summary",{gallery:"images",comparison:["left","right"]})
    const first = snapshot([a,b])
    expect(first.state).toEqual(snapshot([b,a,a]).state)
    expect(first.vector).toEqual(snapshot([b,a]).vector)
    expect(first.vector.size).toBe(2)
    const reverse = new PinnedArtifact(pin,[b])
    reverse.merge([a])
    expect(reverse.snapshot().bytes).toEqual(first.bytes)
    const editor = service.connect("editor",pin)
    const reader = service.connect("reader",pin)
    const events:number[] = []
    const stop = editor.subscribe(s=>events.push(s.sessionSeq))
    editor.update([a])
    service.connect("bot",pin).update([b])
    const update = editor.update([a])
    expect(update.changed).toBe(false)
    expect(events).toEqual([1,2])
    expect(update.projection).toEqual(first.state)
    expect(update.bytes).toEqual(first.bytes)
    expect(snapshot([editor.sync().bytes!]).state).toEqual(first.state)
    expect(reader.published()).toBeNull()
    expect(()=>reader.sync()).toThrow("unavailable")
    const request = {operation:"save",expectedRevision:0,sessionSeq:2,projection:first.state}
    expect(()=>editor.publish({...request,projection:{note:"substitute"}})).toThrow("projection")
    const saved = editor.publish(request)
    expect(saved.snapshotBytesDigest).toBe(createHash("sha256").update("norn.crdt.snapshot/v1\n")
      .update(update.bytes!).digest("hex"))
    const frontier = Buffer.from(saved.frontierB64,"base64url").toString()
    expect(frontier.slice(0,4)).toBe("NLR1")
    expect(JSON.parse(frontier.slice(4))).toEqual({version:1,frontier:Object.fromEntries(first.vector)})
    expect(saved.evidence.digest).toBe(saved.sealDigest)
    expect(reader.published()).toEqual(saved)
    expect(()=>editor.publish({...request,expectedRevision:1})).toThrow("reused")
    const later = editor.update([human.edit(0,0,"new")])
    expect(()=>editor.publish({...request,operation:"different",sessionSeq:3,projection:later.projection})).toThrow("revision")
    expect(service.collect()).toBe(1)
    expect(()=>editor.publish({...request,operation:"moved",expectedRevision:1})).toThrow("draft")
    stop()
    service.close()
    service = open()
    const again = service.connect("editor",pin)
    expect(again.publish(request)).toEqual(saved)
    expect(again.published()).toEqual(saved)
    expect(again.sync().sessionSeq).toBe(3)
    enabled = false
    expect(()=>again.publish(request)).toThrow("unavailable")
    expect(()=>again.update([a])).toThrow("unavailable")
    expect(()=>again.published()).toThrow("unavailable")
  } finally { service.close(); rmSync(dir,{recursive:true,force:true}) }
})

test("cross-room, deleted private fields, incomplete history and excessive snapshots are refused",()=>{
  const doc = new PinnedArtifact(pin)
  const foreign = new PinnedArtifact({...pin,room:"other"}).edit(0,0,"foreign")
  expect(()=>doc.merge([foreign])).toThrow("operation")
  const bad = new LoroDoc()
  const map = bad.getMap("views~"+doc.key)
  map.set("private",55)
  bad.commit()
  map.delete("private")
  expect(()=>doc.merge([bad.export({mode:"update"})])).toThrow()
  const partial = new LoroDoc()
  const note = partial.getText("note~"+doc.key)
  note.insert(0,"initial")
  const from = partial.version()
  note.insert(0,"extra")
  expect(()=>doc.merge([partial.export({mode:"update",from})])).toThrow("history")
  expect(()=>doc.merge([new Uint8Array(snapshotLimit+1)])).toThrow("limit")
  expect(loroFrontier(new Map([["18446744073709551614",5],["2",1]])).wire.toString())
    .toBe('NLR1{"version":1,"frontier":{"2":1,"18446744073709551614":5}}')
  expect(()=>loroFrontier(new Map(Array.from({length:30000},(_,i)=>[`${i}` as const,123])))).toThrow("limit")
  expect(doc.projection()).toEqual({note:""})
})

test("recovery collects staged blobs and leaves no published reference after interrupted commit",()=>{
  let grants = 0
  const db = openPinnedArtifacts(":memory:",(_actor,_pin,permission)=>permission!=="publish" || ++grants===1)
  try {
    const editor = db.connect("writer",pin)
    const {projection,sessionSeq} = editor.update([new PinnedArtifact(pin).edit(0,0,"draft")])
    expect(()=>editor.publish({operation:"op",expectedRevision:0,sessionSeq,projection})).toThrow()
    expect(editor.published()).toBeNull()
    expect(db.collect()).toBe(1)
  } finally { db.close() }
})

const widget = {kind:"metrics",view:"lab.totals",columns:["total"]} as const
const revision = "a".repeat(64)
const reader = {orgId:"local",environmentId:"dev",session:"active",revision,
  send:async (path:string,init:RequestInit)=>{
    expect(init.method).toBe("GET")
    expect(new Headers(init.headers).get("x-norn-session")).toBe("active")
    const viewId = path.split("?")[0]!.split("/").at(-1)
    return Response.json({viewId,snapshotVersion:7,limit:1,rows:[{total:viewId==="lab.totals" ? "5.05" : "7.12",hidden:91}]})
  }}

test("KPI reads disclose only the selected metric, preserve exact decimals and distinguish stale, denied and zero",async ()=>{
  expect(await readPinTile(reader,widget,"total")).toEqual({status:"available",value:"5.05",snapshot:7})
  expect(await readPinTile(reader,widget,"hidden")).toEqual({status:"unavailable"})
  expect(await readPinTile(reader,widget,"total",8)).toEqual({status:"stale"})
  for (const [status,state] of [[409,"stale"],[403,"unavailable"]] as const)
    expect(await readPinTile({...reader,send:async()=>new Response(null,{status})},widget,"total")).toEqual({status:state})
  const get = (row:unknown)=>readPinTile({...reader,send:async()=>Response.json({
    viewId:widget.view,snapshotVersion:9,rows:[row],limit:1})},widget,"total")
  expect(await get({hidden:99})).toEqual({status:"unavailable"})
  expect(await get({total:0})).toEqual({status:"available",value:"0",snapshot:9})
})

function context():PaneContext {
  const scope = {orgId:pin.orgId,environmentId:pin.environmentId}
  const source = "lab.Item"
  const policyId = "lab.read"
  const views = ["lab.totals","lab.other"].map(viewId=>({viewId,from:source,access:policyId,defaultLimit:1,maxLimit:10,
    select:[{name:"total",ty:{kind:"decimal"},value:{kind:"aggregate"}}]}))
  const object = {name:source,scope:["org","environment"],properties:{}}
  const policy = {policyId,rules:[{ruleId:"show",actions:["norn.read"],resourceType:source,
    allOf:[{role:{anyOf:["member"]}}],scope:{dimensions:["org","environment"]}}],extensions:{"norn.v2/1.0.0":{access:{policyId}}}}
  return {...scope,reader,space:"main",room:pin.room,actor:"reader",roles:["member"],thread:"Messages",current:()=>true,
    catalog:{receiptSha256:revision,version:1,artifacts:[
      {scope,artifactId:source+".entity",payload:{objectType:object,extensions:{"norn.v2/1.0.0":{object,views}}}},
      {scope,artifactId:policyId+".policy",payload:policy},
    ]},
    pages:[{id:"summary",title:"Summary",definition:revision,source,accent:"indigo",
      widgets:[widget,{...widget,view:"lab.other"}]}],
    bindings:[{id:"a",page:"summary",index:0,view:"lab.totals",unit:"m"},{id:"b",page:"summary",index:1,view:"lab.other",unit:"m",action:"lab.add"}],
    actions:["lab.add"]}
}

const compare = 'root=Panes("Compare","a","b")'
test("OpenUI requires a single literal plan and two current authorized widgets before mounting",async ()=>{
  for (const code of [compare+"\nx=Note()",compare+" #",compare.slice(0,-1),compare.replace('"a"','Query("a")'),
    compare.replace('"b"','"a"'),compare.replace("Panes","Html"),compare.replace("Compare","Delete")])
    expect(()=>parsePanes(code)).toThrow()
  const c = context()
  expect((await composePanes(c,'root=Panes("Thread","","")',false)).panes).toHaveLength(0)
  expect((await composePanes(c,'root=Panes("Live","a","")',false)).panes).toHaveLength(1)
  expect(pinnedPanes({comparison:["a","b"]})).toBe(compare)
  const split = await composePanes(c,compare,false)
  expect(split.props.delta).toBe("2.07 m")
  expect(JSON.stringify(split)).not.toContain("hidden")
  await expect(composePanes({...c,reader:{...reader,send:async()=>new Response(null,{status:403})}},compare,false))
    .rejects.toThrow("unavailable")
  expect((await composePanes({...c,bindings:[c.bindings[0]!,{...c.bindings[1]!,scope:"other"}]},compare,false)).delta).toBeNull()
  expect(split.layout.blocks[0]?.kind).toBe("columns")
  expect(split.delta).toBe("2.07")
  expect((await composePanes(c,compare,true,"B")).panes.map(p=>p.id)).toEqual(["b"])
  expect((await composePanes({...c,bindings:[c.bindings[0]!,{...c.bindings[1]!,unit:"kg"}]},compare,false)).delta).toBeNull()
  await expect(composePanes({...c,roles:[]},compare,false)).rejects.toThrow("unavailable")
  await expect(composePanes({...c,bindings:c.bindings.slice(0,1)},compare,true)).rejects.toThrow("Unknown")
  await expect(composePanes({...c,pages:[{...c.pages[0] as object,widgets:[{...widget,columns:["hidden"]}]}]},compare,false)).rejects.toThrow("hidden")
  const reading = {scope:"one",unit:"m",tile:{status:"available" as const,value:"10",snapshot:1}}
  expect(difference(reading,{...reading,scope:"two"})).toBeNull()
  expect(difference(reading,{...reading,tile:{...reading.tile,snapshot:2}})).toBeNull()
})

test("space shortcuts recheck room visibility and only open previews",()=>{
  const shortcuts = spaceShortcuts()
  const c = context()
  shortcuts.visit(c,compare)
  expect(shortcuts.list(c)).toHaveLength(0)
  shortcuts.visit(c,compare)
  expect(shortcuts.open(c,compare)).toEqual({kind:"preview",code:compare,actions:["lab.add"]})
  for (const change of [{actor:"other"},{actions:[]},{space:"other"},{roles:[]},{room:"other"}])
    expect(shortcuts.list({...c,...change})).toHaveLength(0)
})

const source = `
import { Norn, T } from "@norn/authoring/v2"
export const lab = Norn.domain({namespace:"lab",version:"1.0.0",scope:["org","environment"],access:"lab.access"})
export const Item = Norn.object(lab,{name:"Item",implements:["core.Process"],properties:{label:T.text({maxBytes:64})}})
export const add = Norn.action(lab,{id:"add",produces:{item:Item},input:{label:Item.properties.label},decide:ctx=>({write:{item:{label:ctx.input.label}}})})
export const access = Norn.access(lab,{id:"access",roles:["member"]})
`

test("real cell simulation, discard, moved main and explicit guarded replay",async ()=>{
  const dir = mkdtempSync(join(tmpdir(),"fork-work-"))
  const main = join(dir,"live.sqlite")
  const module = join(dir,"sample.ts")
  writeFileSync(module,source)
  const seed = Bun.spawnSync([nativeCli(),"perform","lab.add","--source",module,"--foundation","--org","local","--env","dev",
    "--db",main,"--actor","tester","--role","member","--idempotency-key","seed","--input",
    JSON.stringify({ids:{item:"initial"},input:{label:"original"}})],{cwd:dir})
  expect(seed.exitCode).toBe(0)
  const cell = await startLocalCell(main,"local","dev","main")
  const authority = {actor:"tester",roles:["member"],actions:["lab.add"],fields:["label"],revision:"1"}
  const reserve = cellWrites()
  const live = localReader(cell,"local","dev","tester",["member"])
  const host = {main,scratch:dir,orgId:"local",environmentId:"dev",objectType:"lab.Item",
    current:()=>authority,live,reserve:()=>reserve(cell.base,true)}
  const step = {action:"lab.add",ids:{item:"trial"},input:{label:"candidate"}}
  let fork:Awaited<ReturnType<typeof createFork>> | undefined
  try {
    const base = await cellHead(host)
    fork = await createFork(host,base)
    await fork.recordForkStep(step)
    expect((await fork.computeDisclosedDiff()).records).toEqual([{id:"trial",baseline:null,candidate:{label:"candidate"}}])
    expect(await cellHead(host)).toEqual(base)
    await fork.discardFork()
    expect(await cellHead(host)).toEqual(base)
    await expect(fork.recordForkStep(step)).rejects.toThrow("unavailable")
    fork = await createFork(host,base)
    await fork.recordForkStep(step)
    const review = await fork.computeDisclosedDiff()
    expect((await installedAction(live,"lab.add",{item:"other"},{label:"independent"},"independent")).kind).toBe("committed")
    await expect(fork.mergeIntoLive(review.digest)).rejects.toThrow("Rebase")
    await fork.discardFork()
    const moved = await cellHead(host)
    expect(moved.commits).toBe(base.commits+1)
    fork = await createFork(host,moved)
    await fork.recordForkStep(step)
    await expect(fork.mergeIntoLive(review.digest)).rejects.toThrow("Review")
    expect((await fork.mergeIntoLive((await fork.computeDisclosedDiff()).digest)).status).toBe("merged")
    expect((await cellHead(host)).commits).toBe(moved.commits+1)
  } finally {
    await fork?.discardFork()
    cell.child.kill()
    await cell.child.exited
    rmSync(dir,{recursive:true,force:true})
  }
},60000)

test("Work host binds publication and draft access to the active session, workspace and room grant",async ()=>{
  const home = mkdtempSync(join(tmpdir(),"room-host-"))
  const module = join(home,"sample.ts")
  writeFileSync(module,source)
  let allowed = true
  const host = await runOperationsHost({home,assets:home,port:0,revision:()=>revision,identity:{kind:"sample"},
    users:[{id:"editor",name:"Editor",workspaceRoles:{local:["member"]}}],
    workspaces:[{id:"local",environmentId:"dev",name:"Local",practice:true,sourcePaths:{lab:module}}],
    roomAccess:(actor,target)=>allowed && actor==="user:editor" && target.room===pin.room && target.pin===pin.pin
      ? {space:"main",edit:true,publish:true,bindings:[],actions:[],thread:"Messages"} : null})
  try {
    const headers = new Headers({origin:host.url,"content-type":"application/json"})
    const post = (path:string,body:string|Uint8Array)=>fetch(host.url+path,{method:"POST",headers,body:typeof body==="string" ? body : Uint8Array.from(body)})
    const login = await post("/api/demo/actors/editor","{}")
    headers.set("cookie",login.headers.get("set-cookie")!.split(";")[0]!)
    const me = async ()=>(await fetch(host.url+"/api/me",{headers})).json()
    headers.set("x-norn-session",(await me()).sessionPin)
    expect((await post("/api/workspaces/local/activate","{}")).ok).toBe(true)
    const path = (action:string)=>"/api/host/v1/rooms/discussion/pins/notes/"+action+"?orgId=local&environmentId=dev"
    headers.set("x-norn-revision",revision)
    expect((await post(path("published"),"{}")).status).toBe(409)
    headers.set("x-norn-session",(await me()).sessionPin)
    const replica = new PinnedArtifact(pin)
    headers.set("content-type","application/octet-stream")
    const updated = await post(path("draft"),replica.edit(0,0,"shared"))
    expect(updated.status).toBe(200)
    expect(updated.headers.get("x-norn-pin-sequence")).toBe("1")
    expect(snapshot([new Uint8Array(await updated.arrayBuffer())]).state).toEqual({note:"shared"})
    headers.set("content-type","application/json")
    const body = JSON.stringify({operation:"publish",sessionSeq:1,expectedRevision:0,projection:replica.projection()})
    const result = await post(path("published"),body)
    expect(result.status).toBe(200)
    expect((await result.json()).metadata.actorKey).toBe("user:editor")
    const mounted = await fetch(host.url+path("panes"),{headers})
    expect((await mounted.json()).mode).toBe("Thread")
    const client = ()=>pinSession({...reader,session:headers.get("x-norn-session")!,send:(path,init)=>
      fetch(host.url+path,{...init,headers:{...Object.fromEntries(headers),...init.headers}})},pin)
    const first = client(), second = client()
    const saved = await first.sync()
    expect(saved.expectedRevision).toBe(1)
    const notified = first.sync(undefined,AbortSignal.timeout(5000))
    await second.sync()
    const review = await second.sync(second.replica.edit(0,0,"new "))
    expect((await notified).projection).toEqual({note:"new shared"})
    expect((await second.publish("next",review)).metadata.revision).toBe(2)
    expect((await post(path("published").replace("local","other"),body)).status).toBe(403)
    allowed = false
    expect((await post(path("published"),body)).status).toBe(403)
    expect((await fetch(host.url+path("draft"),{headers})).status).toBe(403)
  } finally { await host.close(); rmSync(home,{recursive:true,force:true}) }
},30000)
