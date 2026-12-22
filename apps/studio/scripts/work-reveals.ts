import { readDocument } from "../src/lib/exact.ts"

type Activity = { count:number; disclosing:boolean }

export function cellWrites() {
  const active = new Map<string,Activity>()
  return (origin:string, disclosing:boolean) => {
    const state = active.get(origin) ?? {count:0,disclosing:false}
    if (state.disclosing || (disclosing && state.count)) return null
    state.count++
    state.disclosing = disclosing
    active.set(origin,state)
    return () => {
      if (!--state.count) active.delete(origin)
    }
  }
}

export function revealTarget(endpoint:string) {
  return /^\/v1\/objects\/([^/]+)\/([^/]+?)(?:\/reveal|:reveal)$/.exec(endpoint)
}

function field(object:unknown, key:string):unknown {
  if (!object || typeof object !== "object" || Array.isArray(object) || !Object.hasOwn(object,key)) return undefined
  return Reflect.get(object,key)
}

export function versionedReveal(api:unknown) {
  const path = field(field(api,"paths"),"/v1/objects/{type}/{id}/reveal")
  const body = field(field(path,"post"),"requestBody")
  const schema = field(field(field(body,"content"),"application/json"),"schema")
  const ref = field(schema,"$ref")
  const prefix = "#/components/schemas/"
  const resolved = typeof ref === "string" && ref.startsWith(prefix)
    ? field(field(field(api,"components"),"schemas"),ref.slice(prefix.length))
    : ref === undefined ? schema : null
  const properties = field(resolved,"properties")
  const version = field(properties,"expectedVersion")
  return field(version,"type") === "integer" && field(version,"minimum") === 1 &&
    field(field(properties,"property"),"type") === "string" &&
    field(field(properties,"idempotencyKey"),"type") === "string"
}

function runtimeApi(binary:string):unknown {
  try {
    const api = Bun.spawnSync([binary,"openapi"], {timeout:10_000})
    return api.exitCode === 0 ? JSON.parse(api.stdout.toString()) : null
  } catch { return null }
}

export const canRevealVersion = (binary:string) => versionedReveal(runtimeApi(binary))

function reads(api:unknown, path:string, wanted:string[]) {
  const read = field(field(field(api,"paths"),path),"get")
  const parameters = field(read,"parameters")
  const names = new Set(Array.isArray(parameters) ? parameters.map(item => field(item,"name")) : [])
  return wanted.every(name => names.has(name))
}

export const listsActivity = (api:unknown) => reads(api,"/v1/activity",["objectType","id","actor","actionId","from","to","limit","cursor"])
export const listsRefusals = (api:unknown) => reads(api,"/v1/activity/refused",["actor","from","to","limit","cursor"])

export function nativeReads(binary:string) {
  const api = runtimeApi(binary)
  return {versionedReveal:versionedReveal(api),activity:listsActivity(api),refusals:listsRefusals(api)}
}

export function selectedVersion(headers:Headers, bytes:Uint8Array | undefined) {
  if (!bytes?.length) return
  try {
    const source = new TextDecoder("utf-8",{fatal:true}).decode(bytes)
    const { document, numbers } = readDocument<unknown>(source,"live")
    const expected = field(document,"expectedVersion")
    if (typeof expected !== "number" || !Number.isSafeInteger(expected) || expected < 1 ||
        numbers.get("/expectedVersion") !== String(expected)) return
    const header = headers.get("if-match")
    if (header !== null && header !== '"' + expected + '"') return
    return expected
  } catch { return }
}

export async function inspectReveal(origin:string, match:RegExpExecArray, scope:string, headers:Headers, bytes:Uint8Array | undefined) {
  const expected = selectedVersion(headers,bytes)
  if (expected === undefined) return 400
  const type = match[1]!, key = match[2]!
  const response = await fetch(origin + "/v1/objects/" + type + "/" + key + scope,{
    method:"GET",cache:"no-store",redirect:"error",signal:AbortSignal.timeout(10_000),
    headers:{authorization:headers.get("authorization")!,accept:"application/json"},
  })
  if (!response.ok) {
    await response.body?.cancel()
    return response.status >= 400 && response.status < 500 ? response.status : 503
  }
  const record = await response.json() as {version?:number;objectType?:string;id?:string}
  if (record?.objectType !== decodeURIComponent(type) || record.id !== decodeURIComponent(key)) return 404
  return record.version === expected ? 200 : 412
}

export async function inspectSourceVersion(origin:string, type:string, id:string, scope:string, expectedScope:string,
  expectedVersion:number, headers:Headers) {
  const response = await fetch(origin + "/v1/objects/" + encodeURIComponent(type) + "/" + encodeURIComponent(id) + scope,{
    method:"GET",cache:"no-store",redirect:"error",signal:AbortSignal.timeout(10_000),
    headers:{authorization:headers.get("authorization")!,accept:"application/json"},
  })
  if (!response.ok) {
    await response.body?.cancel()
    return response.status >= 400 && response.status < 500 ? response.status : 503
  }
  let record: unknown
  try { record = await response.json() } catch { return 403 }
  if (!record || typeof record !== "object" || Array.isArray(record)) return 403
  const value = record as Record<string,unknown>
  const masked = value.masked
  const noMaskedValues = masked === undefined || (masked !== null && typeof masked === "object" && !Array.isArray(masked) && !Object.keys(masked).length)
  if (value.objectType !== type || value.id !== id || value.scope !== expectedScope || value.withheld !== false ||
      !Number.isSafeInteger(value.version) || (value.version as number) < 1 ||
      !value.values || typeof value.values !== "object" || Array.isArray(value.values) ||
      !Array.isArray(value.withheldProperties) || value.withheldProperties.length !== 0 || !noMaskedValues ||
      value.quarantined === true || value.suppressed === true || value.hidden === true) return 403
  return value.version === expectedVersion ? 200 : 412
}
