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

export async function inspectReveal(origin:string, match:RegExpExecArray, scope:string, headers:Headers) {
  const version = /^"([1-9]\d*)"$/.exec(headers.get("if-match") ?? "")?.[1]
  if (!version) return 428
  const expected = Number(version)
  if (!Number.isSafeInteger(expected)) return 400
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
