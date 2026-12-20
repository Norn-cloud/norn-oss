import assert from "node:assert/strict"
import { join } from "node:path"
import { adapters, studioIdentity, studioPath } from "../exact/operations.ts"
import { loadQueue } from "../exact/work-actions.ts"
import type { Send } from "../exact/work-session.ts"
import { runOperationsHost, type OperationsHostOptions } from "./operations-host.ts"

export async function checkStudioSession(config: OperationsHostOptions) {
  const origin = "https://studio.example.com"
  const workspace = config.workspaces[0]!
  const member = config.users[0]!.id
  const headers = { host: new URL(origin).host, origin, "sec-fetch-site":"same-origin", cookie:"session=first",
    authorization:"Bearer ignored", "x-norn-actor":"other", "x-norn-roles":"owner" }
  let id = member, active = true, changed = false, fault = false, version = 1
  let environment = workspace.environmentId
  let remaining: number | undefined
  let sessionLookups = 0, membershipLookups = 0
  const dispatch = async (request: Request) => {
    assert.equal(request.method, "GET")
    assert.equal(request.headers.get("cookie"), headers.cookie)
    assert.equal(request.headers.has("authorization") || request.headers.has("x-norn-actor") || request.headers.has("x-norn-roles"),false)
    assert.equal(request.redirect,"error")
    const user = { id, name:"Studio member", email:"member@example.org" }
    if (fault) return new Response(null,{status:503})
    if (!active) return new Response(null,{status:401})
    if (request.url === origin + "/api/me") {
      membershipLookups++
      if (remaining !== undefined && remaining-- === 0) return new Response(null,{status:401})
      return Response.json({ user, organization:{ id:workspace.id, name:"Shared workspace", role:"owner" },
        environmentId:environment, roles:["supervisor","admin"] })
    }
    assert.equal(request.url,origin + "/api/auth/get-session")
    sessionLookups++
    return Response.json({ user, session:{ id:"session-private", token:"secret-private", updatedAt:String(version),
      userId:changed ? "different" : id, activeOrganizationId:workspace.id, authMethod:"magic_link" } })
  }
  const options = { ...config, home:join(config.home,"shared"), identity:{ kind:"studio" as const, origin, dispatch } }
  const host = await runOperationsHost(options)
  try {
    const send: Send = (path,init) => fetch(host.url + studioPath(origin,path), { ...init,
      headers: { ...headers, ...init.headers }, redirect:"error" })
    const profile = () => send("/api/me",{})
    const api = "/api/host/v1/objects/receivables.Receivable?limit=200&orgId=" + workspace.id + "&environmentId=" + environment
    const action = "/api/host/v2/actions/receivables.open_receivable?orgId=" + workspace.id + "&environmentId=" + environment
    const mount = (path:string) => fetch(host.url + "/work" + path, { method:"POST", headers })
    assert.equal((await fetch(host.url + "/work/api/me", { headers:{host:headers.host} })).status,401)
    for (const path of ["/api/demo/actors/sam","/api/auth/sign-in/email-otp","/api/auth/sign-out","/api/workspaces/one/activate"])
      assert.equal((await mount(path)).status,404)
    for (const path of ["/api/workspaces","/api/auth/sign-out","/api/workspaces/one/activate"])
      assert.equal(studioPath(origin,path),path)
    active = false
    const signedOut = await studioIdentity(send,origin)
    assert(signedOut.signedOut && !signedOut.sample && signedOut.accountUrl === origin + "/")
    const standalone = await studioIdentity(send,"",origin)
    assert(standalone.signedOut && !standalone.sample && !standalone.operations && standalone.accountUrl === origin + "/")
    active = true
    changed = true
    assert.equal((await profile()).status,503)
    changed = false
    fault = true
    await assert.rejects(() => studioIdentity(send,origin))
    fault = false
    const me = await (await profile()).json()
    assert(!JSON.stringify(me).includes("private"))
    assert.deepEqual(me.roles,config.users[0]!.workspaceRoles[workspace.id])
    const person = await studioIdentity(send,origin)
    assert.equal(person.name,"Studio member")
    assert.equal(person.org,"Shared workspace")
    assert.equal(person.workApps[0]?.id,"receivables")
    assert.equal(person.sample,false)
    const pinned = { "x-norn-session":me.sessionPin, "x-norn-revision":me.revision, "content-type":"application/json" }
    const write = () => send(action, { method:"POST", headers:pinned, body: JSON.stringify({
      ids:{receivable:"SHARED-1"}, input:{order_ref:"SHARED-1",customer:"Beacon Foods",account_ref:"Main",
        currency:"USD",amount_minor:4820000}, idempotencyKey:"shared-installation",
    }) })
    id = "unassigned-owner"
    assert.deepEqual((await studioIdentity(send,origin)).workApps,[])
    assert.equal((await send(api,{})).status,403)
    assert.equal((await write()).status,403)
    id = member
    environment = "other"
    assert.deepEqual((await studioIdentity(send,origin)).workApps,[])
    assert.equal((await write()).status,403)
    environment = workspace.environmentId
    const commit = await write()
    assert.equal(commit.status,200)
    assert.equal(typeof (await commit.json()).receiptHash,"string")
    sessionLookups = membershipLookups = 0
    const board = await loadQueue(send,adapters,"receivables",person.workPin,"","",0,"all")
    assert.equal(board.rows[0]?.id,"SHARED-1")
    assert.equal(sessionLookups,2)
    assert(membershipLookups > sessionLookups)
    id = "unassigned-owner"
    assert.equal((await send(api,{headers:pinned})).status,403)
    id = member
    version++
    assert.equal((await write()).status,409)
    const fresh = await (await profile()).json()
    remaining = 1
    assert.equal((await send(api,{headers:{...pinned,"x-norn-session":fresh.sessionPin}})).status,409)
    active = false
    assert.equal((await send(api,{})).status,401)
  } finally { await host.close() }
  await assert.rejects(async () => {
    const reopened = await runOperationsHost({ ...options,identity:{kind:"sample"} })
    await reopened.close()
  }, /identity provider/)
  process.stdout.write("Shared session sample passed for sign-in handoff, scoped grants, stale or revoked membership, owner without duties and isolated sample storage.\n")
}
