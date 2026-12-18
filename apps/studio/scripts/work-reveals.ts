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
