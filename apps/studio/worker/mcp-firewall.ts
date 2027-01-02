const object = (x:unknown):x is Record<string,unknown> => !!x && typeof x === "object" && !Array.isArray(x)
const encoder = new TextEncoder()
const decoder = new TextDecoder("utf-8",{fatal:true})
const metadataSuffix = "/.well-known/oauth-protected-resource"
const actorHeader = "x-norn-mcp-actor"
const clientHeader = "x-norn-mcp-client"
const scopeHeader = "x-norn-mcp-scope"
const subjectHeader = "x-norn-mcp-subject"
const maxDocumentBytes = 16384
const fetchTimeoutMs = 3000
const maxTtlSeconds = 300
const clockSkewSeconds = 30
export const replayLimit = 4096
export const maxRpcBytes = 262144
export const maxRpcDepth = 24
const clientCacheLimit = 256
const clientCacheTtlMs = 300000
const maxTokenBytes = 8192
const defaultRateCapacity = 64
const defaultRateRefill = 16
const bucketLimit = 4096
const allowedAlgs = ["EdDSA","ES256","RS256"] as const
const knownScopes = ["norn.mcp.read","norn.mcp.call","norn.mcp.resume"]
const approvalScope = /(^|[.:_-])approv/i
const executorNames = ["skills","search","describe","call","execute","resume"]
const reservedSuffix = [".localhost",".local",".internal",".arpa",".corp",".lan"]
const secretAuth = ["client_secret_basic","client_secret_post","client_secret_jwt"]

export type McpAudit = {
  at:number
  actor:string
  clientId:string
  method:string
  name:string
  catalogDigest:string
  decision:"allow"|"refuse"
}

export type McpRateLimit = {
  capacity:number
  refillPerSecond:number
}

export type McpFirewallConfig = {
  origin:string
  authorizationServers:readonly string[]
  scopesSupported:readonly string[]
  resourceDocumentation:string
  keys:Readonly<Record<string,readonly JsonWebKey[]>>
  resolveHost:(hostname:string)=>Promise<readonly string[]>
  fetchClient?:(url:string,init:RequestInit,addresses:readonly string[])=>Promise<Response>
  now?:()=>number
  rateLimit?:false|McpRateLimit
  maxBodyBytes?:number
  maxJsonDepth?:number
}

type Alg = typeof allowedAlgs[number]
type Admitted = {request:Request;actor:string;clientId:string;scopes:readonly string[]}
type CachedClient = {document:Record<string,unknown>;expires:number}
type ReplayNode = {until:number;key:string}
type Bucket = {tokens:number;updated:number}

function fail():never { throw Error("Unavailable MCP firewall") }

class ReplayHeap {
  private readonly nodes:ReplayNode[] = []
  get length() { return this.nodes.length }
  peek() { return this.nodes[0] }
  push(until:number,key:string) {
    this.nodes.push({until,key})
    this.up(this.nodes.length-1)
  }
  pop() {
    const top = this.nodes[0]
    const last = this.nodes.pop()
    if (this.nodes.length && last) {
      this.nodes[0] = last
      this.down(0)
    }
    return top
  }
  private up(index:number) {
    while (index > 0) {
      const parent = (index-1) >> 1
      const current = this.nodes[index]
      const above = this.nodes[parent]
      if (!current || !above || above.until <= current.until) break
      this.nodes[index] = above
      this.nodes[parent] = current
      index = parent
    }
  }
  private down(index:number) {
    for (;;) {
      const left = index*2+1
      const right = left+1
      let smallest = index
      const here = this.nodes[smallest]
      const leftNode = this.nodes[left]
      const rightNode = this.nodes[right]
      if (leftNode && here && leftNode.until < here.until) smallest = left
      const chosen = this.nodes[smallest]
      if (rightNode && chosen && rightNode.until < chosen.until) smallest = right
      if (smallest === index) break
      const swap = this.nodes[index]
      const next = this.nodes[smallest]
      if (!swap || !next) break
      this.nodes[index] = next
      this.nodes[smallest] = swap
      index = smallest
    }
  }
}

export function jsonNestingDepth(text:string) {
  let depth = 0, max = 0, quoted = false, escape = false
  for (let i = 0; i < text.length; i++) {
    const char = text[i]!
    if (quoted) {
      if (escape) escape = false
      else if (char === "\\") escape = true
      else if (char === "\"") quoted = false
      continue
    }
    if (char === "\"") quoted = true
    else if (char === "{" || char === "[") {
      depth++
      if (depth > max) max = depth
    } else if (char === "}" || char === "]") {
      if (depth > 0) depth--
    }
  }
  return max
}

async function defaultCimdFetch(url:string,init:RequestInit,addresses:readonly string[]) {
  const bun = typeof Bun !== "undefined"
  const node = typeof process !== "undefined" && !!process.versions?.node
  if (!bun && !node) fail()
  const loaded = await import("./mcp-firewall-net.ts")
  return loaded.pinnedCimdFetch(url,init,addresses)
}

function clip(value:string) {
  return value.length <= 128 ? value : value.slice(0,128)
}

function tokenId(value:string) {
  return value.length > 0 && value.length <= 128 && !/[\s\u0000-\u001f\u007f]/.test(value)
}

function parseIpv4(value:string) {
  const parts = value.split(".")
  if (parts.length !== 4) return
  const octets:number[] = []
  for (const part of parts) {
    if (!/^(0|[1-9]\d{0,2})$/.test(part)) return
    const octet = Number(part)
    if (octet > 255) return
    octets.push(octet)
  }
  return octets as [number,number,number,number]
}

function parseHextet(value:string) {
  if (!/^[0-9a-f]{1,4}$/.test(value)) return
  return Number.parseInt(value,16)
}

function parseIpv6(value:string) {
  if (!value || value.includes("%") || value.includes(":::")) return
  let source = value.toLowerCase()
  let tail: [number,number] | undefined
  if (source.includes(".")) {
    const cut = source.lastIndexOf(":")
    if (cut < 0) return
    const ipv4 = parseIpv4(source.slice(cut+1))
    if (!ipv4) return
    tail = [(ipv4[0]<<8)|ipv4[1], (ipv4[2]<<8)|ipv4[3]]
    source = source.slice(0,cut)
  }
  const halves = source.split("::")
  if (halves.length > 2) return
  const left = halves[0] ? halves[0].split(":").map(parseHextet) : []
  const right = halves.length === 2 && halves[1] ? halves[1].split(":").map(parseHextet) : []
  if (left.some(part=>part === undefined) || right.some(part=>part === undefined)) return
  const body = [...left, ...right] as number[]
  const filled = tail ? 2 : 0
  if (halves.length === 1) {
    if (body.length + filled !== 8) return
    return tail ? [...body, ...tail] : body
  }
  const missing = 8 - filled - body.length
  if (missing < 1) return
  return [...left as number[], ...Array.from({length:missing},()=>0), ...right as number[], ...(tail ?? [])]
}

function ipv4FromHextets(high:number,low:number) {
  return `${high>>8}.${high&255}.${low>>8}.${low&255}`
}

function blockedIpv4(octets:[number,number,number,number]) {
  const [a,b,c] = octets
  return a === 0 || a === 10 || a === 127 || a >= 224 ||
    (a === 100 && b >= 64 && b <= 127) ||
    (a === 169 && b === 254) ||
    (a === 172 && b >= 16 && b <= 31) ||
    (a === 192 && b === 168) ||
    (a === 192 && b === 0 && (c === 0 || c === 2)) ||
    (a === 192 && b === 88 && c === 99) ||
    (a === 198 && (b === 18 || b === 19)) ||
    (a === 198 && b === 51 && c === 100) ||
    (a === 203 && b === 0 && c === 113)
}

function blockedIpv6(hextets:number[]):boolean {
  if (hextets.length !== 8) return true
  const [a,b,c,d,e,f,g,h] = hextets as [number,number,number,number,number,number,number,number]
  if (hextets.every(part=>part === 0) || (a|b|c|d|e|f|g) === 0 && h === 1) return true
  if ((a & 0xfe00) === 0xfc00 || (a & 0xffc0) === 0xfe80 || (a & 0xffc0) === 0xfec0 || (a & 0xff00) === 0xff00) return true
  if (a === 0x0100 && b === 0 && c === 0 && d === 0) return true
  if (a === 0x2001 && b === 0) return true
  if (a === 0x2001 && b === 0x0db8) return true
  if (a === 0x2002) return blockedAddress(ipv4FromHextets(b,c))
  if (a === 0x0064 && b === 0xff9b && c === 0 && d === 0 && e === 0 && f === 0) return blockedAddress(ipv4FromHextets(g,h))
  if (a === 0x0064 && b === 0xff9b && c === 1) return true
  if ((a|b|c|d|e) === 0 && f === 0xffff) return blockedAddress(ipv4FromHextets(g,h))
  if ((a|b|c|d|e) === 0 && f === 0 && (g !== 0 || h !== 0)) return blockedAddress(ipv4FromHextets(g,h))
  if ((a|b|c|d) === 0 && e === 0xffff && f === 0) return blockedAddress(ipv4FromHextets(g,h))
  return false
}

export function blockedAddress(address:string):boolean {
  if (address.includes("%")) return true
  const ipv4 = parseIpv4(address)
  if (ipv4) return blockedIpv4(ipv4)
  const ipv6 = parseIpv6(address)
  if (ipv6) return blockedIpv6(ipv6)
  return true
}

function ipLiteral(hostname:string) {
  const host = hostname.replace(/^\[|\]$/g,"")
  return !!parseIpv4(host) || !!parseIpv6(host) || host.includes(":")
}

function blockedHost(hostname:string) {
  const host = hostname.replace(/^\[|\]$/g,"").replace(/\.+$/,"").toLowerCase()
  if (!host || host === "localhost" || reservedSuffix.some(suffix=>host.endsWith(suffix))) return true
  if (ipLiteral(hostname)) return blockedAddress(hostname.replace(/^\[|\]$/,""))
  return false
}

function httpsUrl(value:string,pathRequired:boolean) {
  let url:URL
  try { url = new URL(value) } catch { fail() }
  if (url.protocol !== "https:" || url.username || url.password || url.hash || url.search) fail()
  if (pathRequired && (url.pathname === "/" || url.pathname === "")) fail()
  if (url.pathname.split("/").some(part=>part === "." || part === "..")) fail()
  if (blockedHost(url.hostname)) fail()
  return url
}

export function assertClientIdentifierUrl(value:string) {
  if (value.includes("@") || value.includes("?") || value.includes("#") || value.includes("\\")) fail()
  const url = httpsUrl(value,true)
  if (url.port !== "" || url.hostname.endsWith(".") || !url.hostname.includes(".") || ipLiteral(url.hostname)) fail()
  if (reservedSuffix.some(suffix=>url.hostname.toLowerCase().endsWith(suffix))) fail()
  if (value !== "https://"+url.host+url.pathname) fail()
  return url
}

function safeHttpsUrl(value:string) {
  const url = httpsUrl(value,true)
  if (url.port !== "" || url.hostname.endsWith(".") || !url.hostname.includes(".") || ipLiteral(url.hostname)) fail()
  return url
}

function decodePart(value:string) {
  if (!/^[A-Za-z0-9_-]+$/.test(value)) fail()
  const padded = value.replace(/-/g,"+").replace(/_/g,"/") + "===".slice((value.length + 3) % 4)
  const binary = atob(padded)
  return Uint8Array.from(binary,c=>c.charCodeAt(0))
}

function parseJson(bytes:Uint8Array) {
  const value:unknown = JSON.parse(decoder.decode(bytes))
  if (!object(value)) fail()
  return value
}

function scopesOf(value:unknown) {
  if (typeof value !== "string" || !value.trim() || value.length > 256) fail()
  const scopes = value.trim().split(/\s+/)
  if (!scopes.length || scopes.some(scope=>!knownScopes.includes(scope) || approvalScope.test(scope))) fail()
  if (new Set(scopes).size !== scopes.length) fail()
  return scopes
}

function audienceMatch(aud:unknown,resource:string) {
  if (aud === resource) return true
  return Array.isArray(aud) && aud.length === 1 && aud[0] === resource
}

function jsonMedia(header:string|null) {
  if (!header) return false
  const base = header.split(";")[0]!.trim().toLowerCase()
  return base === "application/json" || base === "application/oauth-client-metadata+json"
}

function publicJwk(jwk:JsonWebKey) {
  if (["d","p","q","dp","dq","qi","oth","k"].some(field=>field in jwk)) fail()
  if (jwk.use !== undefined && jwk.use !== "sig") fail()
}

function redirectUri(value:unknown) {
  if (typeof value !== "string") fail()
  let url:URL
  try { url = new URL(value) } catch { fail() }
  if (url.username || url.password || url.hash) fail()
  if (url.protocol === "https:") {
    if (url.hostname.endsWith(".") || !url.hostname.includes(".") || blockedHost(url.hostname) || ipLiteral(url.hostname)) fail()
    return
  }
  if (url.protocol === "http:" && (url.hostname === "127.0.0.1" || url.hostname === "[::1]")) return
  fail()
}

function validateClientDocument(document:Record<string,unknown>,clientId:string) {
  if (document.client_id !== clientId) fail()
  if ("client_secret" in document || "client_secret_expires_at" in document) fail()
  const method = document.token_endpoint_auth_method
  if (method !== undefined) {
    if (typeof method !== "string") fail()
    const lowered = method.toLowerCase()
    if (secretAuth.includes(lowered) || lowered.startsWith("client_secret")) fail()
  }
  const methods = document.token_endpoint_auth_methods_supported
  if (methods !== undefined) {
    if (!Array.isArray(methods) || methods.some(item=>{
      if (typeof item !== "string") return true
      const lowered = item.toLowerCase()
      return secretAuth.includes(lowered) || lowered.startsWith("client_secret")
    })) fail()
  }
  if (document.redirect_uris !== undefined) {
    if (!Array.isArray(document.redirect_uris) || !document.redirect_uris.length) fail()
    for (const uri of document.redirect_uris) redirectUri(uri)
  }
  if (document.jwks_uri !== undefined) {
    if (typeof document.jwks_uri !== "string") fail()
    safeHttpsUrl(document.jwks_uri)
  }
}

async function importKey(alg:Alg,jwk:JsonWebKey) {
  if (alg === "RS256") return crypto.subtle.importKey("jwk",jwk,{name:"RSASSA-PKCS1-v1_5",hash:"SHA-256"},false,["verify"])
  if (alg === "ES256") return crypto.subtle.importKey("jwk",jwk,{name:"ECDSA",namedCurve:"P-256"},false,["verify"])
  return crypto.subtle.importKey("jwk",jwk,{name:"Ed25519"},false,["verify"])
}

function octets(bytes:Uint8Array) {
  const copy = new Uint8Array(bytes.byteLength)
  copy.set(bytes)
  return copy
}

async function verifyJwt(alg:Alg,jwk:JsonWebKey,signed:string,signature:Uint8Array) {
  const key = await importKey(alg,jwk)
  const data = octets(encoder.encode(signed))
  const sig = octets(signature)
  if (alg === "RS256") return crypto.subtle.verify("RSASSA-PKCS1-v1_5",key,sig,data)
  if (alg === "ES256") return crypto.subtle.verify({name:"ECDSA",hash:"SHA-256"},key,sig,data)
  return crypto.subtle.verify("Ed25519",key,sig,data)
}

async function boundedBody(response:Response) {
  const length = response.headers.get("content-length")
  if (length && (!/^\d+$/.test(length) || Number(length) > maxDocumentBytes)) fail()
  const reader = response.body?.getReader()
  if (!reader) fail()
  const chunks:Uint8Array[] = []
  let size = 0
  for (;;) {
    const {done,value} = await reader.read()
    if (done) break
    size += value.byteLength
    if (size > maxDocumentBytes) {
      await reader.cancel()
      fail()
    }
    chunks.push(value)
  }
  const bytes = new Uint8Array(size)
  let offset = 0
  for (const chunk of chunks) {
    bytes.set(chunk,offset)
    offset += chunk.byteLength
  }
  return bytes
}

export function stripMcpHeaders(request:Request) {
  const headers = new Headers(request.headers)
  headers.delete(actorHeader)
  headers.delete(clientHeader)
  headers.delete(scopeHeader)
  headers.delete(subjectHeader)
  const stripped = new Request(request,{headers})
  stripped.headers.delete(actorHeader)
  stripped.headers.delete(clientHeader)
  stripped.headers.delete(scopeHeader)
  stripped.headers.delete(subjectHeader)
  return stripped
}

export class McpFirewall {
  readonly origin:string
  readonly resource:string
  readonly metadataUrl:string
  readonly maxBodyBytes:number
  readonly maxJsonDepth:number
  readonly audit:McpAudit[] = []
  private readonly replay = new Map<string,number>()
  private readonly expiry = new ReplayHeap()
  private readonly clients = new Map<string,CachedClient>()
  private readonly buckets = new Map<string,Bucket>()
  private readonly rate:McpRateLimit|undefined
  constructor(readonly config:McpFirewallConfig) {
    const origin = httpsUrl(config.origin,false)
    if (config.origin !== origin.origin) fail()
    if (!config.authorizationServers.length || !config.scopesSupported.length) fail()
    for (const issuer of config.authorizationServers) {
      httpsUrl(issuer,false)
      const keys = config.keys[issuer]
      if (!keys?.length) fail()
      for (const jwk of keys) publicJwk(jwk)
    }
    for (const scope of config.scopesSupported) if (!knownScopes.includes(scope) || approvalScope.test(scope)) fail()
    const documentation = httpsUrl(config.resourceDocumentation,true)
    if (documentation.origin !== origin.origin) fail()
    const maxBodyBytes = config.maxBodyBytes ?? maxRpcBytes
    const maxJsonDepth = config.maxJsonDepth ?? maxRpcDepth
    if (!Number.isInteger(maxBodyBytes) || maxBodyBytes < 1 || !Number.isInteger(maxJsonDepth) || maxJsonDepth < 1) fail()
    if (config.rateLimit !== undefined && config.rateLimit !== false) {
      if (!Number.isInteger(config.rateLimit.capacity) || config.rateLimit.capacity < 1 ||
          !(config.rateLimit.refillPerSecond > 0) || !Number.isFinite(config.rateLimit.refillPerSecond) ||
          !Number.isSafeInteger(Math.ceil(1/config.rateLimit.refillPerSecond))) fail()
    }
    this.origin = origin.origin
    this.resource = origin.origin + "/v1/mcp"
    this.metadataUrl = origin.origin + metadataSuffix + "/v1/mcp"
    this.maxBodyBytes = maxBodyBytes
    this.maxJsonDepth = maxJsonDepth
    this.rate = config.rateLimit === false ? undefined :
      config.rateLimit ?? {capacity:defaultRateCapacity,refillPerSecond:defaultRateRefill}
  }

  metadataPath(pathname:string) {
    return pathname === metadataSuffix || pathname === metadataSuffix + "/v1/mcp"
  }

  metadata() {
    return {
      resource:this.resource,
      authorization_servers:[...this.config.authorizationServers],
      bearer_methods_supported:["header"],
      scopes_supported:[...this.config.scopesSupported],
      resource_documentation:this.config.resourceDocumentation,
    }
  }

  metadataResponse() {
    return Response.json(this.metadata(),{headers:{"cache-control":"no-store","content-type":"application/json"}})
  }

  challenge() {
    return new Response(null,{status:401,headers:{
      "cache-control":"no-store",
      "www-authenticate":'Bearer resource_metadata="'+this.metadataUrl+'"',
    }})
  }

  insufficient() {
    return new Response(null,{status:403,headers:{
      "cache-control":"no-store",
      "www-authenticate":'Bearer error="insufficient_scope", resource_metadata="'+this.metadataUrl+'"',
    }})
  }

  record(entry:Omit<McpAudit,"at">) {
    this.audit.push({at:this.now(),actor:clip(entry.actor),clientId:clip(entry.clientId),
      method:clip(entry.method),name:clip(entry.name),catalogDigest:clip(entry.catalogDigest),decision:entry.decision})
    if (this.audit.length > 1024) this.audit.splice(0,this.audit.length-1024)
  }

  allows(name:unknown,scopes:readonly string[]) {
    if (typeof name !== "string" || !executorNames.includes(name)) return false
    if (name === "resume") return scopes.includes("norn.mcp.resume")
    if (name === "call" || name === "execute") return scopes.includes("norn.mcp.call")
    return scopes.includes("norn.mcp.read")
  }

  methodScope(method:unknown,scopes:readonly string[]) {
    if (method === "tools/call") return true
    if (method === "tools/list" || method === "initialize" || method === "ping" || method === "notifications/initialized")
      return scopes.includes("norn.mcp.read")
    return false
  }

  actor(request:Request) {
    return request.headers.get(actorHeader) ?? ""
  }

  client(request:Request) {
    return request.headers.get(clientHeader) ?? ""
  }

  subject(request:Request) {
    return request.headers.get(subjectHeader) ?? ""
  }

  granted(request:Request) {
    return (request.headers.get(scopeHeader) ?? "").split(" ").filter(Boolean)
  }

  replaySize() {
    return this.replay.size
  }

  tooLarge() {
    return new Response(null,{status:413,headers:{"cache-control":"no-store"}})
  }

  tooDeep() {
    return new Response(null,{status:400,headers:{"cache-control":"no-store"}})
  }

  limited(retryAfter:number) {
    return new Response(null,{status:429,headers:{"cache-control":"no-store","retry-after":String(retryAfter)}})
  }

  async readBody(request:Request) {
    const length = request.headers.get("content-length")
    if (length && (!/^\d+$/.test(length) || Number(length) > this.maxBodyBytes)) return this.tooLarge()
    const reader = request.body?.getReader()
    if (!reader) return new Uint8Array()
    const chunks:Uint8Array[] = []
    let size = 0
    try {
      for (;;) {
        const {done,value} = await reader.read()
        if (done) break
        size += value.byteLength
        if (size > this.maxBodyBytes) {
          await reader.cancel()
          return this.tooLarge()
        }
        chunks.push(value)
      }
    } catch {
      return this.tooDeep()
    }
    const bytes = new Uint8Array(size)
    let offset = 0
    for (const chunk of chunks) {
      bytes.set(chunk,offset)
      offset += chunk.byteLength
    }
    return bytes
  }

  decodeRpc(bytes:Uint8Array) {
    let text:string
    try { text = decoder.decode(bytes) } catch { return this.tooDeep() }
    if (jsonNestingDepth(text) > this.maxJsonDepth) return this.tooDeep()
    try { return JSON.parse(text) as unknown } catch { return null }
  }

  take(subject:string) {
    if (!this.rate) return
    if (!subject) return this.challenge()
    const now = this.now()
    let bucket = this.buckets.get(subject)
    if (!bucket) {
      if (this.buckets.size >= bucketLimit) {
        const oldest = this.buckets.keys().next().value
        if (oldest) this.buckets.delete(oldest)
      }
      bucket = {tokens:this.rate.capacity,updated:now}
    } else {
      const elapsed = Math.max(0,now-bucket.updated)/1000
      bucket.tokens = Math.min(this.rate.capacity,bucket.tokens+elapsed*this.rate.refillPerSecond)
      bucket.updated = now
    }
    if (bucket.tokens < 1) {
      this.buckets.delete(subject)
      this.buckets.set(subject,bucket)
      const wait = Math.ceil((1-bucket.tokens)/this.rate.refillPerSecond)
      return this.limited(Number.isSafeInteger(wait) ? Math.max(1,wait) : 1)
    }
    bucket.tokens -= 1
    this.buckets.delete(subject)
    this.buckets.set(subject,bucket)
  }

  async admit(request:Request):Promise<Admitted|Response> {
    try {
      const headers = new Headers(request.headers)
      headers.delete(actorHeader)
      headers.delete(clientHeader)
      headers.delete(scopeHeader)
      headers.delete(subjectHeader)
      const authorization = headers.get("authorization")
      if (!authorization || !/^Bearer [^\s]+$/.test(authorization)) return this.challenge()
      const claims = await this.verify(authorization.slice(7))
      this.prune(claims.now)
      if (this.replay.has(claims.replayKey)) {
        this.record({actor:claims.actor,clientId:claims.clientId,method:"",name:"",catalogDigest:"",decision:"refuse"})
        return this.challenge()
      }
      const limited = this.take(claims.subject)
      if (limited) return limited
      if (this.replay.size >= replayLimit) {
        this.record({actor:claims.actor,clientId:claims.clientId,method:"",name:"",catalogDigest:"",decision:"refuse"})
        return this.challenge()
      }
      this.replay.set(claims.replayKey,claims.until)
      this.expiry.push(claims.until,claims.replayKey)
      await this.clientDocument(claims.clientId)
      headers.set(actorHeader,claims.actor)
      headers.set(clientHeader,claims.clientId)
      headers.set(scopeHeader,claims.scopes.join(" "))
      headers.set(subjectHeader,claims.subject)
      return {request:new Request(request,{headers,signal:request.signal}),actor:claims.actor,clientId:claims.clientId,scopes:claims.scopes}
    } catch {
      return this.challenge()
    }
  }

  private now() {
    return this.config.now?.() ?? Date.now()
  }

  private prune(now:number) {
    for (;;) {
      const next = this.expiry.peek()
      if (!next || next.until > now) break
      const expired = this.expiry.pop()
      if (expired && this.replay.get(expired.key) === expired.until) this.replay.delete(expired.key)
    }
  }

  private async verify(token:string) {
    if (token.length > maxTokenBytes) fail()
    const parts = token.split(".")
    if (parts.length !== 3 || !parts[0] || !parts[1] || !parts[2]) fail()
    const header = parseJson(decodePart(parts[0]))
    const payload = parseJson(decodePart(parts[1]))
    if (header.typ !== "oauth-id-jag+jwt" || typeof header.alg !== "string" || header.alg === "none" ||
        !allowedAlgs.includes(header.alg as Alg) || header.crit !== undefined) fail()
    const alg = header.alg as Alg
    const iss = payload.iss, sub = payload.sub, clientId = payload.client_id, jti = payload.jti
    if (typeof iss !== "string" || typeof sub !== "string" || typeof clientId !== "string" || typeof jti !== "string" ||
        !iss || !tokenId(sub) || !clientId || !tokenId(jti)) fail()
    if (!this.config.authorizationServers.includes(iss) || !audienceMatch(payload.aud,this.resource)) fail()
    if (payload.resource !== this.resource) fail()
    const iat = payload.iat, exp = payload.exp
    if (typeof iat !== "number" || typeof exp !== "number" || !Number.isInteger(iat) || !Number.isInteger(exp)) fail()
    const now = Math.floor(this.now()/1000)
    if (iat > now + clockSkewSeconds || exp <= now - clockSkewSeconds || exp <= iat || exp - iat > maxTtlSeconds) fail()
    if (payload.nbf !== undefined && (typeof payload.nbf !== "number" || !Number.isInteger(payload.nbf) ||
        payload.nbf > now + clockSkewSeconds || payload.nbf >= exp)) fail()
    const scopes = scopesOf(payload.scope)
    if (scopes.some(scope=>!this.config.scopesSupported.includes(scope))) fail()
    if (header.kid !== undefined && (typeof header.kid !== "string" || !header.kid || header.kid.length > 128)) fail()
    const keys = this.config.keys[iss] ?? fail()
    const kid = typeof header.kid === "string" ? header.kid : undefined
    const candidates = keys.filter(key=>(!kid || ("kid" in key && key.kid === kid)) && (!key.alg || key.alg === alg))
    if (!candidates.length) fail()
    const signature = decodePart(parts[2])
    const signed = parts[0] + "." + parts[1]
    let verified = false
    for (const jwk of candidates) {
      if (await verifyJwt(alg,jwk,signed,signature).catch(()=>false)) {
        verified = true
        break
      }
    }
    if (!verified) fail()
    return {actor:JSON.stringify([iss,sub,clientId]),subject:JSON.stringify([iss,sub]),clientId,scopes,
      replayKey:JSON.stringify([iss,jti]),until:exp + clockSkewSeconds,now}
  }

  private remember(clientId:string,document:Record<string,unknown>) {
    if (this.clients.size >= clientCacheLimit) {
      const oldest = this.clients.keys().next().value
      if (oldest) this.clients.delete(oldest)
    }
    this.clients.set(clientId,{document,expires:this.now()+clientCacheTtlMs})
  }

  private async clientDocument(clientId:string) {
    const cached = this.clients.get(clientId)
    if (cached && cached.expires > this.now()) return cached.document
    if (cached) this.clients.delete(clientId)
    const url = assertClientIdentifierUrl(clientId)
    const addresses = await this.config.resolveHost(url.hostname)
    if (!addresses.length || addresses.some(blockedAddress)) fail()
    const fetchClient = this.config.fetchClient ?? defaultCimdFetch
    const response = await fetchClient(clientId,{
      method:"GET",redirect:"error",cache:"no-store",
      headers:{accept:"application/json"},
      signal:AbortSignal.timeout(fetchTimeoutMs),
    },addresses)
    if (response.status !== 200 || response.redirected || !jsonMedia(response.headers.get("content-type"))) {
      await response.body?.cancel()
      fail()
    }
    const document = parseJson(await boundedBody(response))
    validateClientDocument(document,clientId)
    this.remember(clientId,document)
    return document
  }
}
