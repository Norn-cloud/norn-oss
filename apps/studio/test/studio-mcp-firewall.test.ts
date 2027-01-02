import { expect, test } from "bun:test"
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { agentDefinition, projectAgents } from "../scripts/agent-admission.ts"
import { readAppTemplate } from "../scripts/interface-admission.ts"
import type { ExecutorOptions } from "../worker/studio-executor.ts"
import { McpFirewall, assertClientIdentifierUrl, blockedAddress, jsonNestingDepth, maxRpcBytes, maxRpcDepth,
  replayLimit, stripMcpHeaders, type McpFirewallConfig } from "../worker/mcp-firewall.ts"
import { createPinnedCimdFetcher } from "../worker/mcp-firewall-net.ts"
import { withStudioTools } from "../worker/studio-mcp.ts"

const dir = join(import.meta.dir,"../exact")
const catalog = {pages:[],tools:projectAgents(readAppTemplate(dir),agentDefinition().tools,false).remote}
const origin = "https://norn-host"
const issuer = "https://idp.example.test"
const clientId = "https://client.example.test/oauth/client"
const resource = origin+"/v1/mcp"
const scopes = ["norn.mcp.read","norn.mcp.call","norn.mcp.resume"]

function part(value:object) {
  return Buffer.from(JSON.stringify(value)).toString("base64url")
}

async function keys(alg:"RS256"|"ES256"|"EdDSA") {
  if (alg === "RS256") {
    const pair = await crypto.subtle.generateKey({name:"RSASSA-PKCS1-v1_5",modulusLength:2048,
      publicExponent:new Uint8Array([1,0,1]),hash:"SHA-256"},true,["sign","verify"])
    return {pair,jwk:{...await crypto.subtle.exportKey("jwk",pair.publicKey),kid:"k1",alg,use:"sig"}}
  }
  if (alg === "ES256") {
    const pair = await crypto.subtle.generateKey({name:"ECDSA",namedCurve:"P-256"},true,["sign","verify"])
    return {pair,jwk:{...await crypto.subtle.exportKey("jwk",pair.publicKey),kid:"k1",alg,use:"sig"}}
  }
  const pair = await crypto.subtle.generateKey({name:"Ed25519"},true,["sign","verify"])
  return {pair,jwk:{...await crypto.subtle.exportKey("jwk",pair.publicKey),kid:"k1",alg,use:"sig"}}
}

async function sign(alg:"RS256"|"ES256"|"EdDSA",privateKey:CryptoKey,claims:Record<string,unknown>,header:Record<string,unknown> = {}) {
  const body = part({alg,typ:"oauth-id-jag+jwt",kid:"k1",...header})+"."+part(claims)
  const data = new TextEncoder().encode(body)
  const signature = alg === "RS256" ? await crypto.subtle.sign("RSASSA-PKCS1-v1_5",privateKey,data) :
    alg === "ES256" ? await crypto.subtle.sign({name:"ECDSA",hash:"SHA-256"},privateKey,data) :
    await crypto.subtle.sign("Ed25519",privateKey,data)
  return body+"."+Buffer.from(signature).toString("base64url")
}

function claims(extra:Record<string,unknown> = {}) {
  const now = Math.floor(Date.now()/1000)
  return {iss:issuer,sub:"member",aud:resource,resource,client_id:clientId,jti:crypto.randomUUID(),
    iat:now,exp:now+120,scope:scopes.join(" "),...extra}
}

function documents(overrides:Record<string,unknown> = {}) {
  return async (url:string) => {
    if (overrides.status && url === clientId) return new Response("no",{status:Number(overrides.status)})
    const body = overrides.body ?? {client_id:overrides.client_id ?? url}
    const text = typeof body === "string" ? body : JSON.stringify(body)
    return new Response(text,{status:200,headers:{"content-type":"application/json",
      ...(overrides.length ? {"content-length":String(overrides.length)} : {})}})
  }
}

async function setup(extra:Partial<McpFirewallConfig> = {},alg:"RS256"|"ES256"|"EdDSA" = "RS256") {
  const {pair,jwk} = await keys(alg)
  const config:McpFirewallConfig = {
    origin,authorizationServers:[issuer],scopesSupported:scopes,
    resourceDocumentation:origin+"/docs/mcp",keys:{[issuer]:[jwk]},
    resolveHost:async hostname=>hostname === "client.example.test" ? ["8.8.8.8"] : ["127.0.0.1"],
    fetchClient:documents(),...extra,
  }
  const firewall = new McpFirewall(config)
  const options:ExecutorOptions = {
    principal:request=>request.headers.get("authorization") ?? "",
    firewall,
    inbox:{
      async publish() {},
      async lookup() { throw Error("unused") },
      async cancel() {},
    },
  }
  const host = withStudioTools({async fetch(request) {
    const url = new URL(request.url)
    if (url.pathname === "/v1/definitions") return Response.json({scope:{orgId:"org",environmentId:"dev"},
      version:1,admitted:true,receiptSha256:"a".repeat(64),artifacts:[]})
    const body = await request.json() as {id:number;method:string}
    return Response.json({jsonrpc:"2.0",id:body.id,result:body.method === "tools/list" ?
      {catalogDigest:"native",tools:[{name:"echo",inputSchema:{type:"object"},annotations:{readOnlyHint:true}}]} :
      {isError:false,structuredContent:{ok:true}}})
  }},catalog,undefined,options)
  const token = (extraClaims:Record<string,unknown> = {},header:Record<string,unknown> = {}) =>
    sign(alg,pair.privateKey,claims(extraClaims),header)
  async function rpc(authorization:string|undefined,method:string,params:unknown) {
    return host.fetch(new Request(origin+"/v1/mcp?orgId=org&environmentId=dev",{
      method:"POST",headers:authorization ? {authorization} : {},
      body:JSON.stringify({jsonrpc:"2.0",id:3,method,params}),
    }))
  }
  return {firewall,host,token,rpc,pair,jwk}
}

test("protected resource metadata is derived from the configured origin and issuers",async () => {
  const {host,firewall} = await setup()
  for (const path of ["/.well-known/oauth-protected-resource","/.well-known/oauth-protected-resource/v1/mcp"]) {
    const response = await host.fetch(new Request(origin+path))
    expect(response.status).toBe(200)
    expect(await response.json()).toEqual({
      resource,authorization_servers:[issuer],bearer_methods_supported:["header"],
      scopes_supported:scopes,resource_documentation:origin+"/docs/mcp",
    })
  }
  expect(JSON.stringify(firewall.metadata())).not.toContain("norn.cloud")
  const denied = await host.fetch(new Request(origin+"/v1/mcp?orgId=org&environmentId=dev",{
    method:"POST",body:JSON.stringify({jsonrpc:"2.0",id:3,method:"tools/list",params:{}}),
  }))
  expect(denied.status).toBe(401)
  expect(denied.headers.get("www-authenticate")).toBe('Bearer resource_metadata="'+firewall.metadataUrl+'"')
})

test("CIMD refuses SSRF targets, mismatched documents and oversized fetches",async () => {
  for (const value of ["http://client.example.test/oauth/client","https://127.0.0.1/oauth/client",
    "https://[::1]/oauth/client","https://10.0.0.8/oauth/client","https://192.168.1.9/oauth/client",
    "https://169.254.1.1/oauth/client","https://user:pass@client.example.test/oauth/client",
    "https://client.example.test/oauth/client?next=https://127.0.0.1","https://client.example.test/oauth/client#frag",
    "https://localhost/oauth/client","https://client.example.test/","https://localhost./oauth/client",
    "https://printer.local./oauth/client","https://metadata.google.internal/oauth/client",
    "https://host.docker.internal/oauth/client","https://metadata/oauth/client",
    "https://client.example.test:22/oauth/client","https://client.example.test:6379/oauth/client",
    "https://[::ffff:127.0.0.1]/oauth/client","https://[::ffff:7f00:1]/oauth/client"]) {
    expect(()=>assertClientIdentifierUrl(value)).toThrow()
  }
  for (const address of ["::ffff:127.0.0.1","::ffff:7f00:1","0:0:0:0:0:0:0:1","::0:1","0:0:0:0:0:ffff:127.0.0.1",
    "::1%lo","64:ff9b::7f00:1","64:ff9b:1::1","::7f00:1","::ffff:0:7f00:1","fec0::1","2002:7f00:1::1",
    "100::1","2001::1","192.0.0.1","192.0.2.1","198.18.0.1","198.51.100.1","203.0.113.1"]) {
    expect(blockedAddress(address)).toBe(true)
  }
  expect(blockedAddress("8.8.8.8")).toBe(false)
  const {token,rpc} = await setup({fetchClient:documents({client_id:"https://other.example.test/oauth/client"})})
  expect((await rpc("Bearer "+await token(),"tools/list",{})).status).toBe(401)
  const rebound = await setup({resolveHost:async()=>["10.1.2.3"]})
  expect((await rebound.rpc("Bearer "+await rebound.token(),"tools/list",{})).status).toBe(401)
  const huge = await setup({fetchClient:documents({body:"{\"client_id\":\""+clientId+"\"}","length":20000})})
  expect((await huge.rpc("Bearer "+await huge.token(),"tools/list",{})).status).toBe(401)
})

test("ID-JAG verification refuses bad signatures, audience, replay, scope and alg none",async () => {
  const rsa = await setup()
  const good = await rsa.token()
  const listed = await rsa.rpc("Bearer "+good,"tools/list",{})
  expect(listed.status).toBe(200)
  expect((await listed.json() as {result:{tools:{name:string}[]}}).result.tools.map(t=>t.name))
    .toEqual(["skills","search","describe","call","execute","resume"])
  expect((await rsa.rpc("Bearer "+good,"tools/list",{})).status).toBe(401)
  expect((await rsa.rpc("Bearer "+await rsa.token({aud:"https://other.example.test/v1/mcp"}),"tools/list",{})).status).toBe(401)
  expect((await rsa.rpc("Bearer "+await rsa.token({iss:"https://other.example.test"}),"tools/list",{})).status).toBe(401)
  expect((await rsa.rpc("Bearer "+await rsa.token({scope:"norn.mcp.read norn.mcp.approve"}),"tools/list",{})).status).toBe(401)
  expect((await rsa.rpc("Bearer "+await rsa.token({scope:"norn.approve"}),"tools/list",{})).status).toBe(401)
  const none = part({alg:"none",typ:"oauth-id-jag+jwt"})+"."+part(claims())+"."
  expect((await rsa.rpc("Bearer "+none,"tools/list",{})).status).toBe(401)
  const tampered = good.slice(0,-4)+"abcd"
  expect((await rsa.rpc("Bearer "+tampered,"tools/list",{})).status).toBe(401)
  const expired = await rsa.token({iat:1,exp:2})
  expect((await rsa.rpc("Bearer "+expired,"tools/list",{})).status).toBe(401)
  const readOnly = await rsa.token({scope:"norn.mcp.read"})
  const digest = ((await (await rsa.rpc("Bearer "+readOnly,"tools/list",{})).json()) as {result:{catalogDigest:string}}).result.catalogDigest
  const blocked = await rsa.rpc("Bearer "+await rsa.token({scope:"norn.mcp.read"}),"tools/call",
    {name:"call",arguments:{calls:{path:"tools.cell.echo",input:{}}},catalogDigest:digest})
  expect(blocked.status).toBe(403)
  expect(blocked.headers.get("www-authenticate")).toContain('error="insufficient_scope"')
  expect(rsa.firewall.audit.some(entry=>entry.decision === "refuse" && entry.name === "call")).toBe(true)
  const unknown = await rsa.rpc("Bearer "+await rsa.token(),"tools/call",{name:"approve",arguments:{},catalogDigest:digest})
  expect(((await unknown.json()) as {error?:{code:number}}).error?.code).toBe(-32602)
  for (const alg of ["ES256","EdDSA"] as const) {
    const other = await setup({},alg)
    expect((await other.rpc("Bearer "+await other.token(),"tools/list",{})).status).toBe(200)
  }
})

test("replay stays refused through the clock-skew grace window",async () => {
  let now = Date.now()
  const rsa = await setup({now:()=>now})
  const exp = Math.floor(now/1000)+5
  const token = await rsa.token({iat:exp-10,exp})
  expect((await rsa.rpc("Bearer "+token,"tools/list",{})).status).toBe(200)
  now = exp*1000+1000
  expect((await rsa.rpc("Bearer "+token,"tools/list",{})).status).toBe(401)
})

test("firewall routing strips forged actor headers and refuses unbound origins and methods",async () => {
  const rsa = await setup()
  const forged = {"x-norn-mcp-actor":"forged","x-norn-mcp-subject":"forged"}
  for (const request of [
    new Request("http://norn-host/v1/mcp?orgId=org&environmentId=dev",{method:"POST",headers:forged,
      body:JSON.stringify({jsonrpc:"2.0",id:3,method:"tools/list",params:{}})}),
    new Request("https://evil.test/v1/mcp?orgId=org&environmentId=dev",{method:"POST",headers:forged,
      body:JSON.stringify({jsonrpc:"2.0",id:3,method:"tools/list",params:{}})}),
    new Request(origin+"/v1/mcp?orgId=org&environmentId=dev",{method:"GET",headers:forged}),
    new Request(origin+"/v1/mcp/?orgId=org&environmentId=dev",{method:"POST",headers:forged,
      body:JSON.stringify({jsonrpc:"2.0",id:3,method:"tools/list",params:{}})}),
  ]) {
    const response = await rsa.host.fetch(request)
    expect([401,404,405]).toContain(response.status)
  }
  const refused = await rsa.host.fetch(new Request(origin+"/v1/mcp?orgId=org&environmentId=dev",{method:"POST",
    headers:{authorization:"Bearer "+await rsa.token()},
    body:JSON.stringify({jsonrpc:"2.0",id:3,method:"resources/list",params:{}})}))
  expect(refused.status).toBe(200)
  expect(((await refused.json()) as {error?:{code:number}}).error?.code).toBe(-32602)
  expect((await rsa.rpc("Bearer "+await rsa.token({resource:"https://other.example.test/v1/mcp"}),"tools/list",{})).status).toBe(401)
  expect((await rsa.rpc("Bearer "+await rsa.token({nbf:Math.floor(Date.now()/1000)+120}),"tools/list",{})).status).toBe(401)
  expect((await rsa.rpc("Bearer "+await rsa.token({sub:"mem ber"}),"tools/list",{})).status).toBe(401)
})

test("CIMD rejects unsafe content types, secrets, redirects and mapped DNS answers",async () => {
  const html = await setup({fetchClient:async url=>new Response(JSON.stringify({client_id:url}),
    {status:200,headers:{"content-type":"text/html; fake=json"}})})
  expect((await html.rpc("Bearer "+await html.token(),"tools/list",{})).status).toBe(401)
  const secret = await setup({fetchClient:async url=>Response.json({client_id:url,token_endpoint_auth_method:"client_secret_basic"})})
  expect((await secret.rpc("Bearer "+await secret.token(),"tools/list",{})).status).toBe(401)
  const redirect = await setup({fetchClient:async url=>Response.json({client_id:url,redirect_uris:["javascript:alert(1)"]})})
  expect((await redirect.rpc("Bearer "+await redirect.token(),"tools/list",{})).status).toBe(401)
  const mapped = await setup({resolveHost:async()=>["::ffff:7f00:1"]})
  expect((await mapped.rpc("Bearer "+await mapped.token(),"tools/list",{})).status).toBe(401)
  const pinned:string[][] = []
  const pin = await setup({fetchClient:async (url,_init,addresses)=>{
    pinned.push([...addresses])
    return Response.json({client_id:url})
  }})
  expect((await pin.rpc("Bearer "+await pin.token(),"tools/list",{})).status).toBe(200)
  expect(pinned[0]).toEqual(["8.8.8.8"])
})

test("private JWKs, oversized tokens and invalid kid values are refused",async () => {
  const rsa = await setup()
  expect(()=>new McpFirewall({
    origin,authorizationServers:[issuer],scopesSupported:scopes,resourceDocumentation:origin+"/docs/mcp",
    keys:{[issuer]:[{...rsa.jwk,d:"private"}]},resolveHost:async()=>["8.8.8.8"],
  })).toThrow()
  expect(()=>new McpFirewall({
    origin,authorizationServers:[issuer],scopesSupported:scopes,resourceDocumentation:origin+"/docs/mcp",
    keys:{[issuer]:[{...rsa.jwk,d:""}]},resolveHost:async()=>["8.8.8.8"],
  })).toThrow()
  expect(()=>new McpFirewall({
    origin,authorizationServers:[issuer],scopesSupported:scopes,resourceDocumentation:origin+"/docs/mcp",
    keys:{[issuer]:[{...rsa.jwk,p:"secret"}]},resolveHost:async()=>["8.8.8.8"],
  })).toThrow()
  expect(()=>new McpFirewall({
    origin,authorizationServers:["https://localhost.."],scopesSupported:scopes,resourceDocumentation:origin+"/docs/mcp",
    keys:{[issuer]:[rsa.jwk]},resolveHost:async()=>["8.8.8.8"],
  })).toThrow()
  expect((await rsa.rpc("Bearer "+"a".repeat(8193),"tools/list",{})).status).toBe(401)
  expect((await rsa.rpc("Bearer "+await rsa.token({}, {kid:12345}),"tools/list",{})).status).toBe(401)
  expect((await rsa.rpc("Bearer "+await rsa.token({}, {kid:""}),"tools/list",{})).status).toBe(401)
  for (const doc of [
    {client_secret:"supersecret"},
    {token_endpoint_auth_method:"CLIENT_SECRET_BASIC"},
    {redirect_uris:["https://localhost../cb"]},
    {redirect_uris:["https://metadata.google.internal../cb"]},
    {redirect_uris:["https://metadata/cb"]},
    {redirect_uris:["https://client.example.test./cb"]},
  ]) {
    const bad = await setup({fetchClient:async url=>Response.json({client_id:url,...doc})})
    expect((await bad.rpc("Bearer "+await bad.token(),"tools/list",{})).status).toBe(401)
  }
  const before = rsa.firewall.audit.length
  const badNotif = await rsa.host.fetch(new Request(origin+"/v1/mcp?orgId=org&environmentId=dev",{method:"POST",
    headers:{authorization:"Bearer "+await rsa.token()},
    body:JSON.stringify({method:"notifications/initialized"})}))
  expect(badNotif.status).toBe(400)
  const badJson = await rsa.host.fetch(new Request(origin+"/v1/mcp?orgId=org&environmentId=dev",{method:"POST",
    headers:{authorization:"Bearer "+await rsa.token()},body:"not-json"}))
  expect(badJson.status).toBe(400)
  expect(rsa.firewall.audit.slice(before).filter(entry=>entry.decision === "refuse").length).toBeGreaterThanOrEqual(2)
})

test("replay expiry stays bounded across ten thousand unique ID-JAG verifications",async () => {
  let now = Date.now()
  const rsa = await setup({now:()=>now,rateLimit:false},"EdDSA")
  const admit = async (token:string) => rsa.firewall.admit(new Request(origin+"/v1/mcp?orgId=org&environmentId=dev",{
    method:"POST",headers:{authorization:"Bearer "+token},
    body:JSON.stringify({jsonrpc:"2.0",id:3,method:"tools/list",params:{}}),
  }))
  let live = ""
  for (let i = 0; i < 10000; i++) {
    if (i > 0 && i % 2000 === 0) now += 40000
    const seconds = Math.floor(now/1000)
    const token = await rsa.token({iat:seconds,exp:seconds+5,jti:"scale-"+i})
    expect((await admit(token)) instanceof Response).toBe(false)
    expect(rsa.firewall.replaySize()).toBeLessThanOrEqual(replayLimit)
    expect((await admit(token)) instanceof Response).toBe(true)
    live = token
  }
  expect((await admit(live)) instanceof Response).toBe(true)
  expect(rsa.firewall.replaySize()).toBeLessThanOrEqual(replayLimit)
  const frozen = await setup({now:()=>now,rateLimit:false},"EdDSA")
  const stamp = Math.floor(now/1000)
  for (let i = 0; i < replayLimit; i++) {
    const token = await frozen.token({iat:stamp,exp:stamp+120,jti:"cap-"+i})
    expect((await frozen.firewall.admit(new Request(origin+"/v1/mcp",{
      method:"POST",headers:{authorization:"Bearer "+token},
    }))) instanceof Response).toBe(false)
  }
  expect(frozen.firewall.replaySize()).toBe(replayLimit)
  const overflow = await frozen.token({iat:stamp,exp:stamp+120,jti:"cap-overflow"})
  expect((await frozen.firewall.admit(new Request(origin+"/v1/mcp",{
    method:"POST",headers:{authorization:"Bearer "+overflow},
  }))) instanceof Response).toBe(true)
  expect(frozen.firewall.replaySize()).toBe(replayLimit)
},120000)

function opensslBin() {
  for (const candidate of ["C:\\Program Files\\Git\\usr\\bin\\openssl.exe",
    "C:\\Program Files\\Git\\mingw64\\bin\\openssl.exe"]) {
    if (existsSync(candidate)) return candidate
  }
  const found = Bun.which("openssl")
  if (found) return found
  throw Error("openssl unavailable")
}

function selfSigned(dns:string) {
  const dir = mkdtempSync(join(tmpdir(),"mcp-pin-"))
  const key = join(dir,"key.pem")
  const cert = join(dir,"cert.pem")
  const made = Bun.spawnSync([opensslBin(),"req","-x509","-newkey","rsa:2048","-keyout",key,"-out",cert,
    "-days","1","-nodes","-subj","/CN="+dns,"-addext","subjectAltName=DNS:"+dns],{stdout:"pipe",stderr:"pipe"})
  if (made.exitCode !== 0) {
    rmSync(dir,{recursive:true,force:true})
    throw Error("certificate unavailable")
  }
  return {dir,key:readFileSync(key),cert:readFileSync(cert)}
}

test("pinned CIMD fetcher binds TLS to the vetted address and hostname",async () => {
  const issued = selfSigned("client.example.test")
  const server = Bun.serve({
    hostname:"127.0.0.1",
    port:0,
    tls:{cert:issued.cert,key:issued.key},
    fetch(request) {
      const path = new URL(request.url).pathname
      if (path === "/redirect") return new Response(null,{status:302,headers:{location:"https://evil.example.test/"}})
      if (path === "/huge") return new Response("x".repeat(20000),{headers:{"content-type":"application/json"}})
      if (path === "/empty") return new Response(null,{status:204})
      return Response.json({client_id:clientId})
    },
  })
  const url = "https://client.example.test:"+server.port+"/oauth/client"
  const pinned = createPinnedCimdFetcher({ca:issued.cert,timeoutMs:1500})
  try {
    const ok = await pinned(url,{method:"GET",headers:{accept:"application/json"}},["127.0.0.1"])
    expect(ok.status).toBe(200)
    expect(await ok.json()).toEqual({client_id:clientId})
    await expect(createPinnedCimdFetcher({timeoutMs:800})(url,{method:"GET"},["127.0.0.1"])).rejects.toThrow()
    await expect(pinned(url,{method:"GET"},["1.1.1.1"])).rejects.toThrow()
    await expect(pinned("https://other.example.test:"+server.port+"/oauth/client",{method:"GET"},["127.0.0.1"]))
      .rejects.toThrow()
    await expect(pinned("https://client.example.test:"+server.port+"/redirect",{method:"GET"},["127.0.0.1"]))
      .rejects.toThrow()
    await expect(pinned("https://client.example.test:"+server.port+"/huge",{method:"GET"},["127.0.0.1"]))
      .rejects.toThrow()
    await expect(pinned(url,{method:"GET"},[])).rejects.toThrow()
    const empty = await pinned("https://client.example.test:"+server.port+"/empty",{method:"GET"},["127.0.0.1"])
    expect(empty.status).toBe(204)
    const failover = await pinned(url,{method:"GET"},["::1","127.0.0.1"])
    expect(failover.status).toBe(200)
    expect(await failover.json()).toEqual({client_id:clientId})
  } finally {
    server.stop(true)
    rmSync(issued.dir,{recursive:true,force:true})
  }
},60000)

test("per-subject rate limit returns 429 with retry-after and an audit refusal",async () => {
  const rsa = await setup({rateLimit:{capacity:2,refillPerSecond:0.001}})
  expect((await rsa.rpc("Bearer "+await rsa.token(),"tools/list",{})).status).toBe(200)
  expect((await rsa.rpc("Bearer "+await rsa.token(),"tools/list",{})).status).toBe(200)
  const before = rsa.firewall.audit.length
  const blocked = await rsa.rpc("Bearer "+await rsa.token(),"tools/list",{})
  expect(blocked.status).toBe(429)
  expect(Number(blocked.headers.get("retry-after"))).toBeGreaterThanOrEqual(1)
  expect(rsa.firewall.audit.slice(before).some(entry=>entry.decision === "refuse")).toBe(true)
  const other = await rsa.token({sub:"peer"})
  expect((await rsa.rpc("Bearer "+other,"tools/list",{})).status).toBe(200)
})

test("JSON-RPC body size and nesting depth fail closed before dispatch",async () => {
  const rsa = await setup()
  const token = "Bearer "+await rsa.token()
  const huge = await rsa.host.fetch(new Request(origin+"/v1/mcp?orgId=org&environmentId=dev",{
    method:"POST",headers:{authorization:token,"content-type":"application/json"},
    body:"{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/list\",\"params\":{\"pad\":\""+"x".repeat(maxRpcBytes)+"\"}}",
  }))
  expect(huge.status).toBe(413)
  let nested:unknown = {}
  for (let i = 0; i < maxRpcDepth; i++) nested = [nested]
  const deep = JSON.stringify({jsonrpc:"2.0",id:3,method:"tools/list",params:nested})
  expect(jsonNestingDepth(deep)).toBeGreaterThan(maxRpcDepth)
  const refused = await rsa.host.fetch(new Request(origin+"/v1/mcp?orgId=org&environmentId=dev",{
    method:"POST",headers:{authorization:"Bearer "+await rsa.token(),"content-type":"application/json"},
    body:deep,
  }))
  expect(refused.status).toBe(400)
  expect(rsa.firewall.audit.filter(entry=>entry.decision === "refuse").length).toBeGreaterThanOrEqual(2)
  const allowed = await rsa.rpc("Bearer "+await rsa.token(),"tools/list",{})
  expect(allowed.status).toBe(200)
})

test("chunked oversized POST returns 413 without stalling the body stream",async () => {
  const rsa = await setup()
  const server = Bun.serve({
    hostname:"127.0.0.1",
    port:0,
    fetch(request) {
      const url = new URL(request.url)
      return rsa.host.fetch(new Request(origin+url.pathname+url.search,request))
    },
  })
  try {
    const stream = new ReadableStream({
      start(controller) {
        for (let i = 0; i < 5; i++) controller.enqueue(new Uint8Array(65536))
        controller.close()
      },
    })
    const started = Date.now()
    const response = await Promise.race([
      fetch(new URL("/v1/mcp?orgId=org&environmentId=dev",server.url),{
        method:"POST",body:stream,duplex:"half",
      } as RequestInit),
      Bun.sleep(5000).then(()=>{ throw Error("chunked body read stalled") }),
    ])
    expect(Date.now()-started).toBeLessThan(5000)
    expect(response.status).toBe(413)
    expect(rsa.firewall.audit.some(entry=>entry.decision === "refuse")).toBe(true)
  } finally {
    server.stop(true)
  }
},10000)

test("rate-limited subjects cannot fill replay or CIMD state for other tenants",async () => {
  let fetches = 0
  const rsa = await setup({
    rateLimit:{capacity:2,refillPerSecond:0.001},
    resolveHost:async()=>["8.8.8.8"],
    fetchClient:async url=>{
      fetches++
      return Response.json({client_id:url})
    },
  },"EdDSA")
  expect((await rsa.rpc("Bearer "+await rsa.token({sub:"attacker"}),"tools/list",{})).status).toBe(200)
  expect((await rsa.rpc("Bearer "+await rsa.token({sub:"attacker"}),"tools/list",{})).status).toBe(200)
  const replay = rsa.firewall.replaySize()
  const cimd = fetches
  const before = rsa.firewall.audit.length
  for (let i = 0; i < 4097; i++) {
    const token = await rsa.token({sub:"attacker",jti:"atk-"+i,
      client_id:"https://attacker-"+i+".example.test/oauth/client"})
    const blocked = await rsa.rpc("Bearer "+token,"tools/list",{})
    expect(blocked.status).toBe(429)
    expect(Number(blocked.headers.get("retry-after"))).toBeGreaterThanOrEqual(1)
  }
  expect(rsa.firewall.replaySize()).toBe(replay)
  expect(fetches).toBe(cimd)
  expect(rsa.firewall.audit.slice(before).every(entry=>entry.decision === "refuse")).toBe(true)
  expect((await rsa.rpc("Bearer "+await rsa.token({sub:"honest-victim"}),"tools/list",{})).status).toBe(200)
},120000)

test("throttled subjects stay limited after the bucket map turns over",async () => {
  let now = Date.now()
  const rsa = await setup({now:()=>now,rateLimit:{capacity:1,refillPerSecond:0.000001}},"EdDSA")
  const stamp = () => Math.floor(now/1000)
  expect((await rsa.rpc("Bearer "+await rsa.token({sub:"spammer",iat:stamp(),exp:stamp()+2}),"tools/list",{})).status).toBe(200)
  expect((await rsa.rpc("Bearer "+await rsa.token({sub:"spammer",iat:stamp(),exp:stamp()+2}),"tools/list",{})).status).toBe(429)
  for (let i = 0; i < 4096; i++) {
    now += 40000
    expect((await rsa.rpc("Bearer "+await rsa.token({sub:"other-"+i,iat:stamp(),exp:stamp()+2}),"tools/list",{})).status).toBe(200)
    expect((await rsa.rpc("Bearer "+await rsa.token({sub:"spammer",iat:stamp(),exp:stamp()+2}),"tools/list",{})).status).toBe(429)
  }
},180000)

test("broken bodies return 400 and abort signals reach the host",async () => {
  const rsa = await setup()
  const broken = new ReadableStream({
    start(controller) { controller.error(Error("broken body")) },
  })
  const refused = await rsa.host.fetch(new Request(origin+"/v1/mcp?orgId=org&environmentId=dev",{
    method:"POST",body:broken,duplex:"half",
  } as RequestInit))
  expect(refused.status).toBe(400)
  expect(rsa.firewall.audit.some(entry=>entry.decision === "refuse")).toBe(true)
  let seen:AbortSignal|undefined
  const watching = withStudioTools({async fetch(request) {
    seen = request.signal
    const url = new URL(request.url)
    if (url.pathname === "/v1/definitions") return Response.json({scope:{orgId:"org",environmentId:"dev"},
      version:1,admitted:true,receiptSha256:"a".repeat(64),artifacts:[]})
    await Bun.sleep(50)
    const body = await request.json() as {id:number;method:string}
    return Response.json({jsonrpc:"2.0",id:body.id,result:body.method === "tools/list" ?
      {catalogDigest:"native",tools:[{name:"echo",inputSchema:{type:"object"},annotations:{readOnlyHint:true}}]} :
      {isError:false,structuredContent:{ok:true}}})
  }},catalog,undefined,{
    principal:request=>request.headers.get("authorization") ?? "",
    firewall:rsa.firewall,
    inbox:{async publish() {},async lookup() { throw Error("unused") },async cancel() {}},
  })
  const abort = new AbortController()
  const pending = watching.fetch(new Request(origin+"/v1/mcp?orgId=org&environmentId=dev",{
    method:"POST",headers:{authorization:"Bearer "+await rsa.token({jti:crypto.randomUUID()})},
    body:JSON.stringify({jsonrpc:"2.0",id:3,method:"tools/list",params:{}}),
    signal:abort.signal,
  }))
  await Bun.sleep(10)
  abort.abort()
  await pending.catch(()=>undefined)
  expect(seen?.aborted).toBe(true)
})

test("subnormal rate refill values are refused",async () => {
  const rsa = await setup()
  expect(()=>new McpFirewall({
    origin,authorizationServers:[issuer],scopesSupported:scopes,resourceDocumentation:origin+"/docs/mcp",
    keys:{[issuer]:[rsa.jwk]},resolveHost:async()=>["8.8.8.8"],
    rateLimit:{capacity:1,refillPerSecond:Number.MIN_VALUE},
  })).toThrow()
})

test("concurrent identical ID-JAG tokens admit once and never overflow replay",async () => {
  const rsa = await setup({rateLimit:false},"EdDSA")
  const token = await rsa.token({jti:"same-jti"})
  const admit = (value:string) => rsa.firewall.admit(new Request(origin+"/v1/mcp",{
    method:"POST",headers:{authorization:"Bearer "+value},
  }))
  const same = await Promise.all(Array.from({length:10},()=>admit(token)))
  expect(same.filter(result=>!(result instanceof Response)).length).toBe(1)
  expect(same.filter(result=>result instanceof Response && result.status === 401).length).toBe(9)
  expect(rsa.firewall.replaySize()).toBe(1)
  const fill = await setup({rateLimit:false},"EdDSA")
  for (let i = 0; i < replayLimit-1; i++) {
    const next = await fill.token({jti:"fill-"+i})
    expect((await fill.firewall.admit(new Request(origin+"/v1/mcp",{
      method:"POST",headers:{authorization:"Bearer "+next},
    }))) instanceof Response).toBe(false)
  }
  expect(fill.firewall.replaySize()).toBe(replayLimit-1)
  const burst = await Promise.all(Array.from({length:10},async (_,i)=>{
    const next = await fill.token({jti:"burst-"+i})
    return fill.firewall.admit(new Request(origin+"/v1/mcp",{
      method:"POST",headers:{authorization:"Bearer "+next},
    }))
  }))
  expect(burst.filter(result=>!(result instanceof Response)).length).toBe(1)
  expect(fill.firewall.replaySize()).toBe(replayLimit)
  expect(fill.firewall.replaySize()).toBeLessThanOrEqual(replayLimit)
},120000)

test("stripMcpHeaders removes forged MCP headers even when they are the only headers",() => {
  const stripped = stripMcpHeaders(new Request(origin+"/v1/mcp",{
    method:"POST",headers:{"x-norn-mcp-actor":"forged","x-norn-mcp-scope":"norn.mcp.approve"},body:"{}",
  }))
  expect(stripped.headers.get("x-norn-mcp-actor")).toBe(null)
  expect(stripped.headers.get("x-norn-mcp-client")).toBe(null)
  expect(stripped.headers.get("x-norn-mcp-scope")).toBe(null)
  expect(stripped.headers.get("x-norn-mcp-subject")).toBe(null)
})
