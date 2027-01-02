import { expect, test } from "bun:test"
import { resolver, scopedReader, sha } from "../../../packs/lake-intent/adapter/resolve.ts"
import { intentComposer, parseIntent } from "../exact/studio-intent-composer.ts"
import { clairic, routeIntent, type ClairicGrant, type IntentBinding } from "../exact/studio-intent-router.ts"
import { rankedDirectory, type DirectoryRow } from "../exact/lookup.ts"
import { intentHints, workDirectory } from "../exact/studio-work-stream.ts"
import type { WorkAdapter } from "../exact/work-items.ts"
import { workRequest, workSession, type Send } from "../exact/work-session.ts"
import type { WorkPage } from "../exact/work-pages.ts"
import { searchDirectory } from "../scripts/studio-live-bridge.ts"
import { suggestIntent, type IntentClassifier } from "../scripts/studio-intent-host.ts"

const actions = [{id:"notes.send",phrases:["send","sent"],required:["amount"]}] as const
const rows:DirectoryRow[] = ["east","west"].map(id => ({
  id,type:"notes.Entry",version:2,title:"River",subtitle:id,terms:["5000"],icon:"document",tone:"neutral",
}))
const page:WorkPage = {id:"notes",title:"Notes",size:12,definition:"a".repeat(64),source:"notes.Entry",accent:"indigo",
  bindings:[{action:"notes.send",scope:"record",after:"record",roles:["member"],ids:["entry"],inputs:[]},
    {action:"notes.remove",scope:"record",after:"record",roles:["owner"],ids:["entry"],inputs:[]}]}
const adapter:WorkAdapter = {id:"notes",namespace:"notes",roles:["member","owner"],actions:["notes.send","notes.remove"],
  load:async () => { throw Error("Unexpected record read") }}
const profile = {user:{id:"u"},principal:"user:u",organization:{id:"org"},environmentId:"dev",practice:false,
  sessionPin:"current",revision:"1",roles:["member"],operationPages:[page],searchEnabled:true}
const active = workSession(profile,[adapter])
const bytes = (init:RequestInit) => new TextEncoder().encode(String(init.body))
const current = async () => true
const signal = () => new AbortController().signal
const local = "Sent @River 5k tomorrow"

function composer(binding:IntentBinding) {
  const events:string[] = []
  let version = 2
  const picker = intentComposer({
    actions,route:routeIntent.bind(null,binding),
    reread:async row => { events.push("read"); return {...row,version} },
    preflight:async () => { events.push("check") },
    submit:async () => { events.push("write") },
  },view => events.push(view.matches.map(row => row.id).join(",")),0)
  return {picker,events,advance:() => version++}
}

test("typing projects local mentions, dates and amounts, disabled search stays local and selection rereads", async () => {
  const calls:string[] = []
  const {picker,events,advance} = composer({page:page.id,searchEnabled:false,classifierEnabled:true,
    request:async path => { calls.push(path); return Response.json({}) }})
  for (const phrase of ["Sent","Sent @River",local]) picker.edit(phrase,rows)
  await Bun.sleep(1)
  expect(events.at(-1)).toBe("east,west")
  expect(intentHints(local,["Send"]).query).toBe("river 5000")
  expect(parseIntent(local,actions).tokens.map(token => token.value)).toEqual(["notes.send","river","5000","tomorrow"])
  expect((await picker.resolve())?.matches).toEqual(rows)
  expect(calls).toEqual([])
  advance()
  expect(await picker.choose("west")).toBeFalse()
  await expect(picker.preflight()).rejects.toThrow("Select")
  expect(events.slice(-2)).toEqual(["read",""])
})

test("a suggested action still says which word the search was read as", async () => {
  const binding:IntentBinding = {page:page.id,searchEnabled:true,classifierEnabled:true,request:async path =>
    Response.json(path === "/v1/intent/suggest" ? {suggestion:"notes.send"} :
      {hits:[],corrections:[{word:"rivxr",read_as:"river"}]})}
  const result = await routeIntent(binding,parseIntent("rivxr",actions),actions,rows,signal())
  expect(result).toMatchObject({matches:rows,corrected:true,suggestion:"notes.send",
    prompt:"Showing results for river · Suggested action · send"})
})

test("pinned signed search sends only query data and orders disclosed current versions", async () => {
  const wire:unknown[] = []
  const requests:unknown[] = []
  const send:Send = async (path,init) => {
    requests.push([path,init.method,new Headers(init.headers).get("x-norn-session"),JSON.parse(String(init.body))])
    return searchDirectory(bytes(init),async body => {
      wire.push(JSON.parse(body))
      return Response.json({hits:[
        {object_type:"notes.Entry",object_id:"east",version:1},
        {object_type:"notes.Entry",object_id:"east",version:2,scope:"elsewhere"},
        {object_type:"other.Entry",object_id:"east",version:2},
        {object_type:"notes.Entry",object_id:"missing",version:2},
        {object_type:"notes.Entry",object_id:"west",version:2,snippet:"ignored"},
      ]})
    },path => path === "/v1/objects/notes.Entry",current)
  }
  const {picker} = composer({page:page.id,searchEnabled:true,request:workRequest(send,active).request})
  picker.edit(local,rows)
  expect(requests).toEqual([])
  expect((await picker.resolve())?.matches).toEqual([rows[1]!,rows[0]!])
  expect(requests).toEqual([["/api/host/v2/search/query?orgId=org&environmentId=dev","POST","current",{text:"river 5000"}]])
  expect(wire).toEqual([{by_meaning:false,query:{mode:"hybrid_rrf",text:"river 5000",substring:"river 5000",
    filters:[],top_k:24,include_snippets:false,fix_typos:true}}])
})

test("records found only by meaning stay apart, listed, current and without an action", async () => {
  const hit = (type:string,id:string,version=2) => ({object_type:type,object_id:id,version,score:0.8})
  const answer = (related:unknown) => async (_:string,init:RequestInit) => searchDirectory(bytes(init),
    async () => Response.json({hits:[],total_hits:0,related,meaning:"used"}),path => path === "/v1/objects/notes.Entry",current)
  const close = [hit("other.Entry","east"),hit("notes.Entry","west"),hit("notes.Entry","east",1),hit("notes.Entry","gone")]
  expect(await rankedDirectory(rows,"late deliveries",answer(close))).toEqual({matches:[],related:[rows[1]!]})
  expect(await rankedDirectory(rows,"river",answer(close))).toEqual({matches:rows})
  const asked:unknown[] = []
  const filling:Send = async (_,init) => searchDirectory(bytes(init),async body => {
    asked.push(JSON.parse(body).by_meaning)
    return Response.json({hits:[],total_hits:0,meaning:"catching_up"})
  },() => true,current)
  expect(await rankedDirectory(rows,"late deliveries",filling,undefined,true)).toEqual({matches:[],waiting:true})
  expect(asked).toEqual([true])
  expect(await rankedDirectory(rows,"late deliveries",answer(Array(6).fill(close[1])))).toEqual({matches:[]})
})

test("edits cancel requests and late hits cannot restore a previous generation", async () => {
  const late = Promise.withResolvers<Response>()
  const signals:AbortSignal[] = []
  const {picker,events} = composer({page:page.id,searchEnabled:true,request:async (_,init) => {
    signals.push(init.signal!)
    return late.promise
  }})
  picker.edit(local,rows)
  const resolving = picker.resolve()
  picker.edit("Sent @River 5k #east",rows)
  expect(signals[0]?.aborted).toBeTrue()
  late.resolve(Response.json({hits:[{type:"notes.Entry",id:"west",version:2}]}))
  expect(await resolving).toBeUndefined()
  expect(events.at(-1)).toBe("east")
})

const principal = {org:"org",environment:"dev",actor:"user:u",tenant:"default"}
const instant = "2026-01-01T00:00:00.000Z"
const observation = {source:"message",record:"draft",digest:sha("draft"),extractor:"text",segments:[],
  occurredOn:instant,recordedAt:instant}
const decision = (first:number,other:number) => ({answers:{intent:{choice:"action_0",confidence:first,
  probabilities:{action_0:first,other}}}})

function classifier(run:IntentClassifier["run"]):IntentClassifier {
  return {tenant:principal.tenant,run,observation:() => "draft",
    adapter:resolver(scopedReader(principal,new Map([["draft",observation]]),new Map([["draft",[]]]),true)),
    authorize:(_,id,digest,input) => id && digest === observation.digest ? {
      revision:"r1",state:input.text,actions:{"notes.send":"Send","notes.remove":"Remove"},
      ...(input.attachment ? {media:input.attachment === "voice" ? {audio:["YQ=="]} : {images:["Yg=="]}} : {}),
    } : undefined}
}

function classifyRequest(binding:IntentClassifier):Send {
  return async (path,init) => {
    if (path !== "/v1/intent/suggest" || init.method !== "POST") throw Error("Unexpected request")
    return suggestIntent(binding,principal,[page],profile.roles,bytes(init),current)
  }
}

test("Clef is opt-in and suggestions never authorize actions or include directory rows", async () => {
  const calls:unknown[] = []
  const binding = classifier(async (id,body) => { calls.push([id,body]); return decision(0.95,0.05) })
  const cross = await suggestIntent(binding,{...principal,environment:"other"},[page],profile.roles,
    bytes({body:JSON.stringify({text:"handle this",page:page.id,actions:["notes.send"]})}),current)
  expect(await cross.json()).toEqual({suggestion:null})
  const {picker,events} = composer({page:page.id,searchEnabled:false,classifierEnabled:true,request:classifyRequest(binding)})
  picker.edit(local,rows)
  await picker.resolve()
  expect(calls).toHaveLength(0)
  picker.edit("handle @River",rows)
  expect((await picker.resolve())?.suggestion).toBe("notes.send")
  expect(() => picker.choose("east")).toThrow("Incomplete")
  await expect(picker.submit()).rejects.toThrow("Review")
  picker.edit(local,rows)
  for (const media of ["receipt","voice"]) expect((await picker.resolve(media))?.suggestion).toBe("notes.send")
  expect(calls).toHaveLength(3)
  expect(calls[0]).toEqual(["@cf/cloudflare/clef-omni",{model:"clef-omni",state:"handle @River",
    questions:{intent:{type:"choice",instructions:"Which action does the message describe?",
      criteria:{action_0:"Send",other:"Unclear or none of these"}}}}])
  expect(calls[1]).toMatchObject(["@cf/cloudflare/clef-omni",{images:["Yg=="]}])
  expect(calls[2]).toMatchObject(["@cf/cloudflare/clef-omni",{audio:["YQ=="]}])
  binding.authorize = () => undefined
  expect((await picker.resolve("voice"))?.suggestion).toBeUndefined()
  expect(calls).toHaveLength(3)
  expect(events).not.toContain("check")
  expect(events).not.toContain("write")
})

test("weak, close, malformed and revoked distributions abstain before extraction", async () => {
  const outputs = [decision(0.65,0.35),decision(0.52,0.48),decision(0.99,0.5),decision(NaN,0),{},decision(0.97,0.03)]
  let calls = 0
  const binding = classifier(async () => {
    if (++calls === outputs.length) binding.authorize = () => undefined
    return outputs[calls-1]
  })
  const {picker} = composer({page:page.id,searchEnabled:false,classifierEnabled:true,request:classifyRequest(binding)})
  picker.edit("unclear",rows)
  for (const _ of outputs) expect((await picker.resolve())?.suggestion).toBeUndefined()
  expect(calls).toBe(outputs.length)
})

const scores = {confidence:0.99,p_null:0.01}
const grant:ClairicGrant = {revision:"r2",state:"read this",fields:{amount:{type:"number"}},
  images:["Yg=="],documents:[{base64:"Yw==",pages:3}]}

test("Clef then separately granted Clairic extract an image and PDF into review evidence only", async () => {
  const calls:unknown[] = []
  const binding = classifier(async model => { calls.push(model); return decision(0.98,0.02) })
  binding.extraction = {authorize:(_,__,digest,input,action) =>
    digest === observation.digest && input.attachment === "receipt" && action === "notes.send" ? grant : undefined,
    run:async (model,body) => { calls.push([model,body]); return {answers:{amount:{...scores,type:"number",value:12}}} }}
  const options = {page:page.id,searchEnabled:false,classifierEnabled:true,request:classifyRequest(binding)}
  const result = await routeIntent(options,parseIntent(grant.state,actions),actions,rows,signal(),"receipt")
  expect(result.suggestion).toBe("notes.send")
  expect(result.extraction?.candidates).toMatchObject([{id:"amount",value:12,needsReview:false}])
  expect(result.prompt).toContain("amount 12")
  expect(calls).toEqual(["@cf/cloudflare/clef-omni",["@cf/cloudflare/clairic",
    {model:"clairic",fields:grant.fields,state:grant.state,images:["Yg=="],documents:["Yw=="]}]])
})

test("a throwing Clairic call preserves the authorized Clef suggestion without extracted fields", async () => {
  const binding = classifier(async () => decision(0.98,0.02))
  let calls = 0
  binding.extraction = {authorize:() => grant,run:async () => { calls++; throw Error("Inference unavailable") }}
  const options = {page:page.id,searchEnabled:false,classifierEnabled:true,request:classifyRequest(binding)}
  const result = await routeIntent(options,parseIntent(grant.state,actions),actions,rows,signal(),"receipt")
  expect(calls).toBe(1)
  expect(result.suggestion).toBe("notes.send")
  expect(result.extraction).toBeUndefined()
})

test("failed extraction cannot revive a revoked classification grant", async () => {
  const binding = classifier(async () => decision(0.98,0.02))
  binding.extraction = {authorize:() => grant,run:async () => {
    binding.authorize = () => undefined
    throw Error("Inference unavailable")
  }}
  const response = await classifyRequest(binding)("/v1/intent/suggest",{method:"POST",
    body:JSON.stringify({page:page.id,text:grant.state,attachment:"receipt",actions:["notes.send"]})})
  expect(response.status).toBe(409)
  expect(await response.text()).toBe("")
})

test("uncertain, null and low-confidence fields stay missing, even with a guess", async () => {
  const fields = {title:{type:"text"},date:{type:"date"},time:{type:"time"},at:{type:"datetime"},
    length:{type:"duration",unit:"hours"},items:{type:"list",items:"number"}} as const
  const result = await clairic(() => ({state:"read",revision:"r",fields}),async () => ({answers:{
    title:{...scores,type:"text",value:"guess",p_null:0.8},
    date:{...scores,type:"date",value:"2026-01-01",confidence:0.5},
    time:{...scores,type:"time",value:null,guess:"08:00"},
    at:{...scores,type:"datetime",value:"2026-01-01T08:00:00Z"},
    length:{...scores,type:"duration",unit:"hours",value:2},
    items:{...scores,type:"list",value:[3,4],p_nulls:[0,0.8]},
  }}))
  expect(result.candidates.map(item => item.value)).toEqual([null,null,null,"2026-01-01T08:00:00Z",2,null])
  expect(result.candidates.filter(item => item.needsReview).map(item => item.id)).toEqual(["title","date","time","items"])
  expect(JSON.stringify(result.evidence)).not.toContain("guess")
})

test("estimate and forecast intervals are ordered, bounded, and complete", async () => {
  const range = {min:0,max:100}
  const fields = {cost:{type:"estimate",...range},trend:{type:"forecast",horizon:2,...range}} as const
  const band = {median:12,p10:8,p90:18}
  const read = (steps:unknown[]) => clairic(() => ({state:"read",revision:"r",fields}),async () => ({answers:{
    cost:{type:"estimate",...band,value:12},trend:{type:"forecast",steps,...scores},
  }}))
  const result = await read([band,band])
  expect(result.candidates).toMatchObject([{needsReview:true,intervals:band},{needsReview:false,value:[band,band]}])
  await expect(read([band])).rejects.toThrow("horizon")
  await expect(read([band,{...band,p90:11}])).rejects.toThrow("interval")
})

test("Clairic refuses missing, changed and oversized grants and rejects malformed answers", async () => {
  let calls = 0
  const run = async () => { calls++; return {} }
  await expect(clairic(() => undefined,run)).rejects.toThrow("unavailable")
  await expect(clairic(() => ({...grant,images:["YQ==","Yg=="]}),run)).rejects.toThrow("pages")
  expect(calls).toBe(0)
  let allowed = true
  await expect(clairic(() => allowed ? grant : undefined,async () => { allowed = false; return {} })).rejects.toThrow("Stale")
  for (const bad of [{confidence:2},{p_null:NaN},{value:"12"},{type:"date"}]) {
    await expect(clairic(() => grant,async () => ({answers:{amount:{type:"number",value:12,...scores,...bad}}}))).rejects.toThrow()
  }
})

test("Work reads only the installed aggregate and surfaces stale, unavailable, and absent measures", async () => {
  const widget = {kind:"metrics",view:"notes.Volume",columns:["count"]}
  const me = {...profile,operationPages:[{...page,widgets:[widget]}]}
  const paths:string[] = []
  let response = new Response('{"viewId":"notes.Volume","snapshotVersion":3,"rows":[{"count":9007199254740993}]}')
  const send:Send = async (path,init) => {
    if (path === "/api/me") return Response.json(me)
    paths.push(init.method+" "+path)
    return response
  }
  const query = (text:string) => workDirectory(send,[adapter],page.id,active.pin,text,true)
  expect(await query("Compare volume")).toEqual({matches:[],related:[],waiting:false,prompt:"count 9007199254740993"})
  expect(paths).toEqual(["GET /api/host/v1/views/notes.Volume?orgId=org&environmentId=dev"])
  expect((await query("sum missing")).prompt).toBe("Report unavailable")
  expect(paths).toHaveLength(1)
  response = new Response(null,{status:409})
  expect((await query("total volume")).prompt).toBe("Report is stale")
  response = new Response(null,{status:503})
  expect((await query("total volume")).prompt).toBe("Report unavailable")
  response = Response.json({viewId:"notes.Volume",snapshotVersion:4,rows:[{}]})
  expect((await query("total volume")).prompt).toBe("Report unavailable")
})
