import { deepStrictEqual, notStrictEqual, strictEqual } from "node:assert/strict"
import { expect, test } from "bun:test"
import type { SocketLike } from "@norn/sdk/live"
import { Arbitrary, Effect, between, checkProperty, literals, oneOf } from "../../../tools/norn-ts/test/property.ts"
import { followStudio, scheduleWake, triage, visibleTriage, type StudioUpdate, type Triage } from "../exact/studio-live-stream.ts"
import { disclosedActivity, overdueActions, searchDirectory, studioEvents } from "../scripts/studio-live-bridge.ts"
import { directoryLookup, rankedDirectory, type DirectoryRow } from "../exact/lookup.ts"
import { intentComposer, intentPreview, parseIntent } from "../exact/studio-intent-composer.ts"
import { decide, evidenceMap, projectConfirmation, projectPoll, scrub, timelineAnchors, vote,
  type OcrPage, type Poll } from "../exact/studio-stream-blocks.ts"
import { workDirectory } from "../exact/studio-work-stream.ts"
import { workSession, type Send } from "../exact/work-session.ts"
import { loadQueue, prepareStep, submitStep } from "../exact/work-actions.ts"
import type { WorkAdapter } from "../exact/work-items.ts"

class Socket implements SocketLike {
  readyState = 1
  protocol = "norn.live.v2"
  sent: {type:string; id:string; path?:string; since?:string}[] = []
  listeners = new Map<string, ((event:{code?:number;data?:unknown}) => void)[]>()
  addEventListener(type:string, handler:(event:{code?:number;data?:unknown}) => void) {
    this.listeners.set(type,[...this.listeners.get(type) ?? [],handler])
  }
  emit(type:string, data?:unknown) {
    for (const listener of this.listeners.get(type) ?? []) listener({data:JSON.stringify(data),code:1006})
  }
  send(data:string) { this.sent.push(JSON.parse(data)) }
  close() { this.readyState = 3 }
  snapshot(id:string, digest:string, status = 200) {
    this.emit("message",{type:"snapshot",id,digest,status,at:1,body:{title:digest}})
  }
}

const scope = {org:"org",env:"dev",revision:"release",session:"one"}
const visible = [{kind:"room",path:"/v1/objects/chat.Room/r"}, {kind:"thread",path:"/v1/objects/chat.Thread/t"}] as const
const tick = () => new Promise<void>(resolve => setImmediate(resolve))

async function session(session:string) {
  const sockets:Socket[] = []
  const updates:StudioUpdate[] = []
  const retry: (() => void)[] = []
  const stream = followStudio({...scope,session},visible,update => updates.push(update),{
    origin:"https://studio.example.test",mounted:true,
    connect(url) {
      expect(url).toBe("wss://studio.example.test/work/api/host/v1/subscribe?orgId=org&environmentId=dev&session=" + session + "&revision=release")
      const socket = new Socket()
      sockets.push(socket)
      return socket
    },
    delay:() => 5,
    schedule: (run,ms) => { if (ms === 5) retry.push(run) },
  })
  await tick()
  const socket = sockets[0]!
  socket.emit("open")
  expect(socket.sent.map(message => message.path)).toEqual(visible.map(read => read.path + "?orgId=org&environmentId=dev"))
  socket.snapshot("s1","room")
  expect(updates.at(-1)?.state).toBe("offline")
  socket.snapshot("s2","thread")
  return {stream,sockets,socket,retry,updates}
}

test("two live sessions isolate changes, permission loss and late frames", async () => {
  const a = await session("one"), b = await session("two")
  for (const {socket,updates} of [a,b]) {
    socket.emit("message",{type:"change",id:"s2",from:"thread",digest:"new",at:2,
      ops:[{op:"set",at:["title"],value:"Updated"}]})
    const update = updates.at(-1)!
    if (update.state !== "current") throw Error("No settled update")
    expect([...update.answers.values()][1]?.body).toEqual({title:"Updated"})
  }
  a.socket.snapshot("s2","forbidden",403)
  a.socket.snapshot("s1","late")
  expect(a.updates.at(-1)).toEqual({state:"revoked"})
  expect(a.socket.readyState).toBe(3)
  expect(b.updates.at(-1)?.state).toBe("current")
  b.socket.emit("message",{type:"access",scope:"one",model:1})
  b.socket.emit("message",{type:"access",scope:"two",model:1})
  expect(b.updates.at(-1)).toEqual({state:"revoked"})
})

test("published live windows keep their publication-time snapshots regardless of read timing", async () => {
  type Step =
    | { kind: "snapshot"; slot: number; version: number }
    | { kind: "read"; pick: number }
    | { kind: "behind"; slot: number }
    | { kind: "close" }
  const step: Arbitrary.Arbitrary<Step> = oneOf<Step>(
    Arbitrary.all({ kind: literals(["snapshot"] as const), slot: between(0, 2), version: between(1, 20) }),
    Arbitrary.all({ kind: literals(["read"] as const), pick: between(0, 15) }),
    Arbitrary.all({ kind: literals(["behind"] as const), slot: between(0, 2) }),
    Arbitrary.all({ kind: literals(["close"] as const) }),
  )
  const scenario = Arbitrary.all({
    width: between(2, 3),
    steps: Arbitrary.array(step, { minLength: 3, maxLength: 16 }),
  })
  const reads = [
    { kind: "room", path: "/v1/objects/chat.Room/r" },
    { kind: "thread", path: "/v1/objects/chat.Thread/t" },
    { kind: "page", path: "/v1/views/inbox" },
  ] as const
  const fullPaths = reads.map(read => read.path + "?orgId=org&environmentId=dev")
  await Effect.runPromise(checkProperty(
    "each published window keeps the snapshots current at publication regardless of when it is read",
    scenario,
    ({ width, steps }) => Effect.promise(async () => {
      const activeReads = reads.slice(0, width)
      const activePaths = fullPaths.slice(0, width)
      const sockets: Socket[] = []
      const live = new Map<string, string>()
      const published: { update: Extract<StudioUpdate, { state: "current" }>; expected: [string, string][] }[] = []
      const stream = followStudio({ ...scope, session: "retained" }, activeReads, update => {
        if (update.state === "current") published.push({ update, expected: Array.from(live.entries()) })
      }, {
        origin: "https://studio.example.test",
        mounted: true,
        connect() {
          const socket = new Socket()
          sockets.push(socket)
          return socket
        },
        delay: () => 5,
        schedule() {},
      })
      await tick()
      const socket = sockets[0]!
      socket.emit("open")
      const subFor = new Map<string, string>()
      const syncSubs = () => {
        for (const msg of socket.sent) {
          if (msg.type === "subscribe" && msg.path) subFor.set(msg.path, msg.id)
        }
      }
      syncSubs()
      const assertWindow = (entry: { update: Extract<StudioUpdate, { state: "current" }>; expected: [string, string][] }) => {
        const map = entry.update.answers
        strictEqual(entry.update.answers, map)
        deepStrictEqual(
          Array.from(map.entries()).map(([path, snap]) => [path, snap.digest]),
          entry.expected,
        )
      }
      let closed = false
      let seq = 0
      for (const action of steps) {
        if (action.kind === "snapshot") {
          const path = activePaths[action.slot % width]!
          const id = subFor.get(path)!
          const digest = `d${seq++}-v${action.version}`
          if (!closed) live.set(path, digest)
          socket.snapshot(id, digest)
        } else if (action.kind === "behind") {
          const path = activePaths[action.slot % width]!
          const id = subFor.get(path)!
          if (!closed) live.delete(path)
          socket.emit("message", { type: "behind", id, since: seq })
          syncSubs()
        } else if (action.kind === "close") {
          closed = true
          live.clear()
          stream.close()
        } else if (published.length > 0) {
          assertWindow(published[action.pick % published.length]!)
        }
      }
      stream.close()
      for (let i = 0; i < published.length; i++) {
        assertWindow(published[i]!)
        if (i > 0) notStrictEqual(published[i]!.update.answers, published[i - 1]!.update.answers)
      }
    }),
    { runs: 100, seed: 20261228 },
  ))
})

test("reconnect, broken chains and behind replace only the requested subscription", async () => {
  const {socket,sockets,updates,retry} = await session("one")
  socket.emit("close")
  expect(updates.at(-1)).toEqual({state:"offline"})
  retry[0]!()
  await tick()
  const next = sockets[1]!
  next.emit("open")
  expect(next.sent.map(row => row.since)).toEqual(["room","thread"])
  next.snapshot("s1","room")
  next.emit("message",{type:"change",id:"s2",from:"other",digest:"new",at:3,ops:[]})
  expect(next.sent.at(-1)).toMatchObject({type:"subscribe",id:"s3"})
  expect(next.sent.at(-1)?.since).toBeUndefined()
  socket.snapshot("s2","old")
  next.snapshot("s2","ignored")
  expect(updates.at(-1)?.state).toBe("offline")
  next.snapshot("s3","fresh")
  expect(updates.at(-1)?.state).toBe("current")
  next.emit("message",{type:"behind",id:"s3",since:2})
  expect(updates.at(-1)).toEqual({state:"behind"})
  expect(next.sent.at(-1)).toMatchObject({type:"subscribe",id:"s4"})
  next.snapshot("s4","caught-up")
  next.emit("message",{type:"refused",id:"s1",code:"denied",message:"Denied"})
  expect(updates.at(-1)).toEqual({state:"revoked"})
})

test("live bridge sends only invalidations and stops after permission loss", async () => {
  let allowed = true
  const send = Promise.withResolvers<() => void>()
  const cell = Bun.serve({hostname:"127.0.0.1",port:0,
    fetch(request,server) {
      if (request.headers.get("authorization") !== "Bearer sample") return new Response(null,{status:401})
      if (!server.upgrade(request,{headers:{"sec-websocket-protocol":"norn.live.v2"}})) return new Response(null,{status:400})
    },
    websocket:{message(socket,raw) {
      const {id,path,type} = JSON.parse(String(raw))
      if (type !== "subscribe" || path !== visible[0].path + "?orgId=org&environmentId=dev") return
      const emit = () => socket.send(JSON.stringify({type:"snapshot",id,digest:"one",status:200,at:1,body:{title:"Hidden text"}}))
      emit()
      send.resolve(emit)
    }},
  })
  const abort = new AbortController()
  try {
    const response = studioEvents({origin:cell.url.origin,search:"?orgId=org&environmentId=dev",tokenSeconds:60,
      token:() => "sample",current:() => allowed,confirmed:async () => allowed,permits:async () => true},scope,[visible[0]],abort.signal)
    const reader = response.body!.getReader()
    const read = async () => new TextDecoder().decode((await reader.read()).value)
    expect(await read()).toContain("offline")
    expect(await read()).toBe('data: {"state":"current","sequence":2}\n\n')
    allowed = false
    const emit = await send.promise
    emit()
    expect(await read()).toContain("revoked")
    expect((await reader.read()).done).toBeTrue()
  } finally { abort.abort(); await cell.stop(true) }
})

test("snooze generations survive restart and reject early, stale, resumed, settled and duplicate wakes", () => {
  const initial = visibleTriage(undefined,false)
  const first = triage(initial,{kind:"snooze",due:10},0)
  const second = triage(first,{kind:"snooze",due:20},5)
  const wake = {kind:"wake",generation:second.generation} as const
  expect(() => triage(second,{...wake,generation:first.generation},30)).toThrow("Inactive")
  expect(() => triage(second,wake,19)).toThrow("Inactive")
  for (const kind of ["resume","work"] as const) {
    expect(() => triage(triage(second,{kind},6),wake,21)).toThrow("Inactive")
  }
  const settled = visibleTriage(second,true)
  expect(settled.generation).toBeGreaterThan(second.generation)
  expect(() => triage(settled,wake,30)).toThrow("settled")
  let restored:Triage = JSON.parse(JSON.stringify(second))
  scheduleWake(restored,generation => { restored = triage(restored,{kind:"wake",generation},30) },() => 30)
  expect(restored).toEqual({state:"inbox",generation:3})
  expect(() => triage(restored,wake,30)).toThrow("Inactive")
})

const actions = [{id:"chat.send",phrases:["sent","send"],required:["amount"]}] as const
const rows:DirectoryRow[] = ["east","west"].map(id => ({
  id,type:"chat.Item",version:2,title:"Ahmed",subtitle:id + " site",terms:["5000"],icon:"document",tone:"neutral",
}))

test("local phrases preserve UTF-16 offsets and narrow ambiguous candidates", () => {
  const draft = parseIntent("Sent Ahmed 5k",actions)
  expect(intentPreview(draft,rows).matches).toHaveLength(2)
  const narrow = parseIntent("Sent Ahmed 5k for east site expenses",actions)
  expect(intentPreview(narrow,rows).matches.map(hit => hit.id)).toEqual(["east"])
  const tagged = parseIntent("📄 Sent @Ahmed 5,000.00 #east tomorrow",actions)
  expect(tagged.tokens.map(t => [t.kind,t.value])).toEqual([["action","chat.send"],["mention","ahmed"],
    ["amount","5000"],["tag","east"],["date","tomorrow"]])
  expect(tagged.runs.map(run => run.text).join("")).toBe(tagged.text)
  expect(parseIntent("Sent @Ahmed 2026-02-30",actions).conflict).toBeTrue()
  expect(parseIntent("Sent @Ahmed",actions).missing).toEqual(["amount"])
  expect(parseIntent("Sent @Ahmed 5k 7k",actions).conflict).toBeTrue()
  expect(parseIntent("Sent @Ahmed -5k",actions).conflict).toBeTrue()
})

test("typing and discarded responses cannot preflight, write or revive a choice", async () => {
  const late = Promise.withResolvers<DirectoryRow[]>()
  const started = Promise.withResolvers<void>()
  const ready = Promise.withResolvers<void>()
  let reads = 0, checks = 0, allowed = true
  let choices:string[] = []
  const writes:string[] = []
  const composer = intentComposer({
    actions, lookup:async () => {
      if (++reads === 1) { started.resolve(); return late.promise }
      return rows
    },
    reread:async row => allowed ? row : undefined,
    preflight:async ({key}) => { checks++; return key },
    submit:async ({key},preview) => {
      expect(preview).toBe(key)
      writes.push(key)
      if (writes.length === 1) throw Error("Lost acknowledgement")
      return "receipt"
    },
  }, view => {
    choices = view.matches.map(hit => hit.id)
    if (choices.length === 1) ready.resolve()
  },0)
  composer.edit("Sent Ahmed 5k")
  await started.promise
  composer.edit("Sent Ahmed 5k east site")
  await ready.promise
  late.resolve([])
  await tick()
  expect(choices).toEqual(["east"])
  expect([reads,checks,writes.length]).toEqual([2,0,0])
  composer.choose("east")
  composer.edit("Sent Ahmed 5k west site",rows)
  await expect(composer.preflight()).rejects.toThrow("Select")
  composer.choose("west")
  await expect(composer.submit()).rejects.toThrow("Review")
  await composer.preflight()
  await expect(composer.submit()).rejects.toThrow("Lost")
  expect(await composer.submit()).toBe("receipt")
  expect(new Set(writes).size).toBe(1)
  allowed = false
  await expect(composer.submit()).rejects.toThrow("unavailable")
  expect(choices).toEqual([])
  expect(writes).toHaveLength(2)
})

test("search can rank only authorized matches at the current version and falls back on missing index", async () => {
  expect(directoryLookup(rows,"@Ahmed")).toEqual(directoryLookup(rows,"Ahmed"))
  const indexed:Send = async (path,init) => {
    expect(path).toBe("/v2/search/query")
    expect(init.method).toBe("POST")
    return searchDirectory(new TextEncoder().encode(String(init.body)),async body => {
      expect(JSON.parse(body).query.include_snippets).toBeFalse()
      return Response.json({hits:[
        {object_type:"other.Item",object_id:"secret",version:2},
        {object_type:"chat.Item",object_id:"unlisted",version:2},
        {object_type:"chat.Item",object_id:"west",version:2},
      ]})
    },path => path === "/v1/objects/chat.Item",async () => true)
  }
  expect((await rankedDirectory(rows,"@Ahmed",indexed)).matches.map(row => row.id)).toEqual(["west","east"])
  const stale = async () => Response.json({hits:[{type:"chat.Item",id:"west",version:1}]})
  expect(await rankedDirectory(rows,"Ahmed",stale)).toEqual({matches:rows})
  expect(await rankedDirectory(rows,"Ahmed",async () => new Response(null,{status:404}))).toEqual({matches:rows})
  await expect(rankedDirectory(rows,"Ahmed",async () => new Response(null,{status:403}))).rejects.toThrow("access")
})

test("a misspelled search applies the strict local match to the corrected words", async () => {
  const stock = ["pumps PO-1042","valves PO-1043","مضخة رئيسية"].map((title,at) => ({...rows[0]!,id:"r"+at,title,subtitle:"",terms:[]}))
  const hit = (type:string,id:string) => ({object_type:type,object_id:id,version:2})
  const ask = (text:string, corrections:unknown, holders=["chat.Item"]) => rankedDirectory(stock,text,async (_,init) =>
    searchDirectory(new TextEncoder().encode(String(init.body)),async body => {
      const {query} = JSON.parse(body)
      return query.mode === "bm25_wand" ? Response.json({hits:holders.map(type => hit(type,"any")),total_hits:holders.length}) :
        Response.json({hits:stock.map(row => hit("chat.Item",row.id)),total_hits:stock.length,corrections})
    },path => path === "/v1/objects/chat.Item",async () => true))
  const pumps = [{word:"pqmxs",read_as:"pumps"}]
  const found = await ask("pqmxs",pumps)
  expect(found.matches.map(row => row.id)).toEqual(["r0"])
  expect(found).toMatchObject({prompt:"Showing results for pumps",corrected:true})
  expect((await ask("الخضمه",[{word:"خضمه",read_as:"مضخه"}])).matches.map(row => row.id)).toEqual(["r2"])
  const swapped = await ask("pumsp",[{word:"pumsp",read_as:"pumps"}])
  expect(swapped).toMatchObject({matches:[{id:"r0"}],prompt:"Showing results for pumps",corrected:true})
  for (const typed of ["valv","valve"]) {
    const unfinished = await ask(typed,[{word:typed,read_as:"pumps"}])
    expect(unfinished.matches.map(row => row.id)).toEqual(["r1"])
    expect(unfinished.corrected).toBeUndefined()
  }
  for (const nothing of [
    ask("PO-1044",undefined), ask("PO-1043 pqmxs",pumps), ask("pqmxs",undefined),
    ask("pqmxs",pumps,["other.Item"]), ask("pqmxs",pumps,[]), ask("pqmxs",[{word:"a"}]),
  ]) expect(await nothing).toEqual({matches:[]})
})

test("the Work picker resolves an admitted offer, checks current grants and sends the same reviewed command on retry", async () => {
  let allowed = true
  const adapter:WorkAdapter = {
    id:"chat",namespace:"chat",roles:["member"],actions:["chat.send"],
    load:async () => ({empty:"",metrics:[],offers:[],rows:rows.map(row => ({
      id:row.id,title:row.title,owner:row.subtitle,version:2,amount:"5,000.00",status:"open",reason:"",
      tone:"neutral",attention:true,contributions:{},facts:[],history:[],
      offers:allowed ? [{id:"send",action:"chat.send",label:"Send",consequence:"Send entry",
        command:() => ({action:"chat.send",ids:{item:row.id},input:{}})}] : [],
    }))}),
  }
  const page = {id:"chat",title:"Chat",size:12,definition:"a".repeat(64),source:"chat.Item",accent:"indigo",
    bindings:[{action:"chat.send",scope:"record",after:"record",roles:["member"],ids:["item"],inputs:[]}]}
  const profile = {user:{id:"u"},principal:"user:u",organization:{id:"org"},environmentId:"dev",practice:false,
    sessionPin:"current",revision:"1",roles:["member"],operationPages:[page],searchEnabled:true}
  const {pin} = workSession(profile,[adapter])
  const calls:string[] = []
  const keys:string[] = []
  const receipt = "sha256:" + "a".repeat(64)
  const send:Send = async (path,init) => {
    if (path === "/api/me") return Response.json(profile)
    const url = new URL(path,"http://localhost")
    expect(url.search).toBe("?orgId=org&environmentId=dev")
    expect(new Headers(init.headers).get("x-norn-session")).toBe("current")
    expect(new Headers(init.headers).get("x-norn-revision")).toBe("1")
    calls.push(url.pathname)
    if (url.pathname === "/api/host/v2/search/query") return Response.json({hits:[]})
    const body = JSON.parse(String(init.body))
    expect(body.ids.item).toBe("east")
    if (url.pathname.endsWith("/preflight")) return Response.json({ok:true})
    keys.push(body.idempotencyKey)
    if (keys.length === 1) throw Error("Lost acknowledgement")
    return Response.json({ok:true,output:{},receiptHash:receipt})
  }
  const lookup = (text:string,compose:boolean) => workDirectory(send,[adapter],"chat",pin,text,compose)
  expect((await lookup("Ahmed",false)).matches).toHaveLength(2)
  expect((await lookup("@Ahmed",true)).matches).toHaveLength(2)
  const {matches} = await lookup("Sent Ahmed 5k east site",true)
  expect(matches).toHaveLength(1)
  expect(calls.every(path => path.endsWith("/search/query"))).toBeTrue()
  const hit = matches[0]!
  const args = ["chat",pin,hit.id,hit.step,""] as const
  const review = await prepareStep(send,[adapter],...args,hit.stamp)
  expect(review.status).toBe("ready")
  expect(keys).toHaveLength(0)
  const submit = () => submitStep(send,[adapter],...args,review.proof)
  expect((await submit()).status).toBe("unknown")
  expect((await submit()).receipt).toBe(receipt)
  expect(keys).toEqual([keys[0]!,keys[0]!])
  allowed = false
  expect((await submit()).status).toBe("stale")
  expect(keys.length).toBe(2)
})

test("poll votes are versioned, eligible, unique and immutable after closing", () => {
  const poll:Poll = {id:"p",question:"When?",version:1,closed:false,eligible:["a","b"],votes:[],
    options:[{id:"1",label:"Now"},{id:"2",label:"Later"}]}
  expect(() => vote(poll,1,"other","1")).toThrow("refused")
  expect(() => vote(poll,1,"a","3")).toThrow("refused")
  const updated = vote(poll,1,"a","2")
  expect(projectPoll(updated,"a")).toMatchObject({canVote:false,version:2})
  expect(projectPoll(updated,"b").options[1]).toMatchObject({selected:false,count:1})
  expect(() => vote(updated,2,"a","1")).toThrow("Already")
  expect(() => vote(updated,1,"b","1")).toThrow("changed")
  expect(() => vote({...updated,closed:true},2,"b","1")).toThrow("closed")
  expect(poll.votes).toHaveLength(0)
})

test("a confirmation replays only the original verdict for a still eligible actor", () => {
  const request = {id:"c",version:1,actor:"a",key:"once",verdict:"approve"} as const
  const result = decide({id:"c",title:"Continue?",version:1,eligible:["a","b"]},request,"receipt")
  expect(projectConfirmation(decide(result,request,"another"),"a")).toMatchObject({receipt:"receipt",canDecide:false})
  expect(() => decide(result,{...request,verdict:"decline"},"another")).toThrow("Already")
  expect(() => decide(result,{...request,actor:"b"},"another")).toThrow("Already")
  expect(() => decide({...result,eligible:[]},request,"another")).toThrow("refused")
})

test("evidence checks UTF-16 boundaries, exact quotations, page and normalized rectangles", () => {
  const summary = {title:"Summary",notice:"Original withheld",fields:[],
    readings:[{id:"r",tone:"neutral" as const,icon:"symbol:document",record:"r",label:"Value",value:"Summary only"}]}
  const rect = {page:2,x:0.1,y:0.2,width:0.2,height:0.1}
  const field = {id:"a",label:"Value",tone:"indigo" as const,segment:0,start:3,end:6,quote:"123",rect}
  const source:OcrPage = {kind:"pdf",title:"Page",page:2,preview:"/preview",fields:[field],segments:[{text:"📄 123",locator:"2"}]}
  expect(evidenceMap(summary,source).boxes[0]).toMatchObject({left:10,top:20,width:20,height:10})
  for (const change of [{start:1},{quote:"124"},{rect:{...rect,x:0.9}},{rect:{...rect,page:1}},{rect:{...rect,x:NaN}}])
    expect(() => evidenceMap(summary,{...source,fields:[{...field,...change}]})).toThrow()
  const withheld = evidenceMap(summary)
  expect(withheld).toMatchObject({kind:"summary",lines:[],boxes:[],preview:"",original:""})
  expect(withheld.readings[0]?.value).toBe("Summary only")
})

test("scrubbing only uses visible markers and disclosed offsets", () => {
  const entry = {visible:true,title:"Entry",day:"Mon"}
  const anchors = timelineAnchors([
    {...entry,id:"start"}, {...entry,id:"hidden",day:"Tue",visible:false,pinned:true,unread:true,title:"Secret"},
    {...entry,id:"plain"}, {...entry,id:"review",needsDecision:true,unread:true}, {...entry,id:"poll",openPoll:true},
    {...entry,id:"last",pinned:true,day:"Tue"},
  ])
  expect(anchors.map(a => a.id)).toEqual(["start","review","poll","last"])
  expect(JSON.stringify(anchors)).not.toContain("Secret")
  expect(scrub(anchors,"",0.48)).toMatchObject({id:"review",position:0.5})
  expect(scrub(anchors,"review","ArrowDown")?.id).toBe("poll")
  expect(scrub(anchors,"review","ArrowUp")?.id).toBe("start")
  expect(scrub(anchors,"","End")?.id).toBe("last")
  expect(anchors[1]?.preview).toContain("Unread")
  expect(anchors[3]?.preview).toContain("Tue")
})

test("activity retains missing attribution, omits field values and refuses another record", () => {
  const entry = {objectType:"chat.Item",id:"r",partial:false,day:"2026-03-01",changedProperties:["label"]}
  const actions = [{actor:"user:a",actionId:"chat.update"}]
  const entries = ["recorded","none","unclear"].map((attribution,i) => ({...entry,
    change:{kind:i === 0 ? "created" : "changed",attribution,actions,fields:[{before:"secret"}]}}))
  const result = disclosedActivity({entries:[...entries,{...entry,partial:true}],nextCursor:"next"},"chat.Item","r")
  expect(result.entries.map(item => item.by)).toEqual(["user:a","","",""])
  expect(result.entries.map(item => item.label)).toEqual(["Created","Changed","Changed · Attribution unclear","Changes"])
  expect(result.partial).toBeTrue()
  expect(JSON.stringify(result)).not.toContain("secret")
  expect(() => disclosedActivity({entries},"chat.Item","other")).toThrow("outside")
})

test("timer summaries show holds only for admitted actions", () => {
  const item = {action:"chat.wake",overdue:2,refused:1,oldest:"hours"}
  const summary = overdueActions({partial:true,actions:[item,{...item,action:"other.wake"}]},new Set(["chat.wake"]))
  expect(summary.timers).toHaveLength(1)
  expect(summary.timers[0]?.held).toBe("1 waiting for permission")
  expect(summary.partial).toBeTrue()
  expect(() => overdueActions({partial:false,actions:[{...item,refused:3}]},new Set(["chat.wake"]))).toThrow()
})

test("Work blocks use current eligible choices and record versions through signed preflight", async () => {
  const options = [{id:"now",label:"Now"},{id:"later",label:"Later"}]
  let closed = false
  let eligible = ["user:a"]
  const adapter:WorkAdapter = {
    id:"chat",namespace:"chat",roles:["member"],actions:["chat.vote","chat.respond"],
    load:async () => ({empty:"",metrics:[],offers:[],rows:[{
      id:"record",title:"Meeting",owner:"",version:2,amount:"",status:"open",reason:"",
      tone:"neutral",attention:true,contributions:{},facts:[],history:[{label:"Attached",value:"",pinned:true}],
      polls:[{id:"poll",version:closed ? 2 : 1,question:"When?",options,votes:[],eligible,closed}],
      confirmations:[{id:"request",title:"Book room",version:1,eligible}],
      offers:[{id:"poll",action:"chat.vote",options},{id:"request",action:"chat.respond",
        options:[{id:"approve",label:"Approve"},{id:"decline",label:"Decline"}]}].map(({id,action,options}) =>
        ({id,action,label:id,consequence:"Record choice",field:"Choice",
          choices:options.map(({id,label}) => ({id,name:label})),
          command:value => ({action,ids:{item:"record"},input:{choice:value}})})),
    }]}),
  }
  const page = {id:"chat",title:"Chat",size:12,definition:"a".repeat(64),source:"chat.Item",accent:"indigo",
    bindings:adapter.actions.map(action => ({action,scope:"record",after:"record",roles:["member"],ids:["item"],
      inputs:[{name:"choice",kind:"text"}]}))}
  const profile = {user:{id:"a"},principal:"user:a",organization:{id:"org"},environmentId:"dev",practice:false,
    sessionPin:"current",revision:"1",roles:["member"],operationPages:[page]}
  const {pin} = workSession(profile,[adapter])
  const calls:string[] = []
  const send:Send = async (path,init) => {
    if (path === "/api/me") return Response.json(profile)
    calls.push(JSON.parse(String(init.body)).input.choice)
    return Response.json({ok:true})
  }
  const load = () => loadQueue(send,[adapter],"chat",pin,"record","",0,"all")
  const queue = await load()
  const item = queue.detail[0]!
  expect(item.polls[0]?.canVote).toBeTrue()
  expect(item.confirmations[0]?.canDecide).toBeTrue()
  expect(item.anchors[0]?.label).toBe("Pinned")
  expect(JSON.stringify(item)).not.toContain("user:a")
  const check = (id:string,value:string) => prepareStep(send,[adapter],"chat",pin,"record",id,value,queue.stamp)
  expect((await check("poll","later")).status).toBe("ready")
  expect((await check("request","approve")).status).toBe("ready")
  closed = true
  expect((await check("poll","now")).status).toBe("stale")
  eligible = []
  expect((await check("request","decline")).status).toBe("stale")
  const latest = (await load()).detail[0]!
  expect(latest.polls[0]?.canVote).toBeFalse()
  expect(latest.confirmations[0]?.canDecide).toBeFalse()
  expect(calls).toEqual(["later","approve"])
})
