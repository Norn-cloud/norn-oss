import { ownedScratch } from "../../../tools/norn-ts/src/owned-process.ts"
import { expect, test } from "bun:test"
import { rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { installedAction } from "../exact/installed.ts"
import { workSession, type Send } from "../exact/work-session.ts"
import { runOperationsHost } from "../scripts/operations-host.ts"
import { canRevealVersion } from "../scripts/work-reveals.ts"
import { nativeCli } from "../scripts/native-cli.ts"

test("Work rechecks the selected cashier, company and version at the signed action boundary", async () => {
  const home = ownedScratch(join(tmpdir(),"work-members-"))
  const origin = "https://studio.example.test"
  const shop = {id:"shop", name:"Shop", environmentId:"trial", practice:false,
    sourcePaths:{treasury:join(import.meta.dir,"../packs/app-cash-count/src/cash-desk.norn.ts")}}
  const cashier = {id:"person-1",name:"Example cashier",workspaceRoles:{shop:["cashier"]}}
  const lead = {id:"person-2",name:"Example supervisor",workspaceRoles:{shop:["supervisor","cashier"]}}
  const outsider = {id:"person-3",name:"Other workspace member",workspaceRoles:{other:["cashier"]}}
  const people = [cashier,lead,outsider]
  let projection = "active"
  let checks = 0
  const dispatch = async (request:Request) => {
    const actor = people.find(p => request.headers.get("cookie") === "sample=" + p.id)
    if (!actor || new URL(request.url).pathname !== "/api/me") return new Response(null,{status:401})
    const listing = request.headers.get("x-norn-session-candidates")
    const organization = { id:actor === outsider ? "other" : "shop", name:"Shop",role:"member" }
    const sessionBinding = {authMethod:"password",revision:(actor === lead ? "a" : "b").repeat(64)}
    const profile = {user:{id:actor.id,name:actor.name,email:"member@example.test"},organization,environmentId:"trial",sessionBinding}
    if (!listing) return Response.json(profile)
    checks++
    const claims = JSON.parse(Buffer.from(listing.split(".")[1]!,"base64url").toString())
    expect(claims).toMatchObject({organizationId:"shop",environmentId:"trial",sub:lead.id,subjects:[cashier.id],
      revision:sessionBinding.revision,aud:origin+"/api/me",iss:origin+"/work"})
    if (projection === "unavailable") return new Response(null,{status:503})
    if (projection === "unsupported") return Response.json(profile)
    return Response.json({...profile,
      organization:{...organization,id:projection === "wrong-company" ? "other" : "shop"},
      sessionBinding:{...sessionBinding,revision:projection === "stale" ? "c".repeat(64) : sessionBinding.revision},
      activeCandidates:projection === "malformed" ? [true,true] : [projection !== "removed"]})
  }
  const start = () => runOperationsHost({home,port:0,serviceOnly:true,workspaces:[shop,{...shop,id:"other",name:"Other"}],users:people,
    identity:{kind:"studio",origin,dispatch},revision:()=>"published"})
  let host:Awaited<ReturnType<typeof start>> | undefined
  try {
    host = await start()
    const call = (person:typeof cashier,path:string,init:RequestInit={}) =>
      fetch(host!.url + "/work/api" + path,{...init,headers:{cookie:"sample="+person.id,host:new URL(origin).host,
        origin,"sec-fetch-site":"same-origin",...init.headers}})
    const me = async (person:typeof cashier) => (await call(person,"/me")).json()
    const scope = "?orgId=shop&environmentId=trial"
    const profile = await me(lead)
    const {actor:supervisor,assignees} = workSession(profile,[])
    const selected = assignees![0]!
    const employee = await me(cashier)
    expect(assignees).toEqual([{id:employee.principal,name:cashier.name}])
    expect(profile.versionedReveal).toBe(canRevealVersion(nativeCli()))
    const send = (person:typeof cashier, me:{sessionPin:string;revision:string}):Send => (path,init) =>
      call(person,"/host"+path+scope,{...init,headers:{"x-norn-session":me.sessionPin,"x-norn-revision":me.revision,...init.headers}})
    const supervisorSend = send(lead,profile)
    const ids = {account:"till"}
    const input = {resource_code:"Counter",account_kind:"cash_till",assigned_cashier_id:selected.id,currency:"USD"}
    const register = (subject:string, suffix="") => supervisorSend("/v2/actions/treasury.register_account"+suffix,{
      method:"POST",headers:{"content-type":"application/json"},
      body:JSON.stringify({input:{...input,assigned_cashier_id:subject},ids,idempotencyKey:"register"})})
    expect((await register(selected.id,"/preflight")).status).toBe(200)
    for (const subject of [supervisor,cashier.id,"user:"+outsider.id]) {
      expect((await register(subject)).status).toBe(403)
      expect((await register(subject,"/preflight")).status).toBe(403)
    }
    for (const outcome of ["removed","unsupported","unavailable","wrong-company","stale","malformed"]) {
      projection = outcome
      const current = await me(lead)
      expect(current.sessionPin).toBe(profile.sessionPin)
      expect(current.assignees ?? []).toEqual([])
      expect((await register(selected.id)).status).toBe(outcome === "removed" ? 403 : 503)
    }
    projection = "active"
    const before = checks
    cashier.workspaceRoles.shop = []
    expect((await me(lead)).assignees).toEqual([])
    expect((await register(selected.id)).status).toBe(403)
    expect(checks).toBe(before)
    cashier.workspaceRoles.shop = ["cashier"]
    const created = await installedAction(supervisorSend,"treasury.register_account",ids,input,"register")
    expect(created.kind).toBe("committed")
    if (created.kind !== "committed") throw Error("Account was not registered")
    const opening = await installedAction(supervisorSend,"treasury.open_shift",ids,{expected_balance:"300.00",previous_shift:0},"open")
    expect(opening.kind).toBe("committed")
    const count = await installedAction(send(cashier,employee),"treasury.submit_count",{...ids,count:"count"},
      {counted_amount:"301.00",shift_number:1},"count")
    expect(count.kind).toBe("committed")
    const target = "/v1/objects/treasury.CashAccount/till"
    const account = await (await supervisorSend(target,{})).json()
    expect(account.version).toBe(3)
    expect(account.values.assigned_cashier_id).toBe(employee.principal)
    const reveal = (request:Send,version:number,suffix="/reveal") => request(target+suffix,{
      method:"POST",headers:{"content-type":"application/json","if-match":'"'+version+'"'},
      body:JSON.stringify({expectedVersion:version,property:"expected_balance",purpose:"Review submitted count",idempotencyKey:"checked"})})
    const protectedRead = await reveal(supervisorSend,3)
    let receiptHash = ""
    if (profile.versionedReveal) {
      expect(protectedRead.status).toBe(200)
      const disclosure = await protectedRead.json()
      expect(disclosure.receipt).toMatchObject({actor:supervisor,id:"till",version:3,property:"expected_balance"})
      receiptHash=disclosure.receipt.receiptHash
      expect(receiptHash).toMatch(/^[a-f0-9]{64}$/)
      expect((await reveal(send(cashier,employee),3)).status).toBe(403)
    } else {
      expect(protectedRead.status).toBe(403)
      expect(await protectedRead.text()).toBe("")
    }
    for (const suffix of ["/reveal",":reveal"]) {
      const stale = await reveal(supervisorSend,2,suffix)
      expect(stale.status).toBe(profile.versionedReveal ? 412 : 403)
      expect(await stale.text()).toBe("")
    }
    await host.close()
    host = undefined
    host = await start()
    const fresh = send(lead,await me(lead))
    expect((await reveal(supervisorSend,3)).status).toBe(409)
    const replay = await fresh("/v2/actions/treasury.register_account",{method:"POST",
      headers:{"content-type":"application/json"},body:JSON.stringify({input,ids,idempotencyKey:"register"})})
    expect((await replay.json()).receiptHash).toBe(created.receipt)
    const readback = await reveal(fresh,3)
    if (profile.versionedReveal) expect((await readback.json()).receipt.receiptHash).toBe(receiptHash)
    else expect(readback.status).toBe(403)
  } finally {
    await host?.close()
    await rm(home,{recursive:true,force:true})
  }
}, 90_000)
