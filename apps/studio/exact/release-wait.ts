import { record, type Send } from "./work-session.ts"

const longest = 30_000, firstPause = 250, longestPause = 2_000
let asked = "", heard = { pin: "", at: 0 }

function parts(pin: string): unknown[] {
  try {
    const value: unknown = JSON.parse(pin)
    return Array.isArray(value) ? value : []
  } catch { return [] }
}

async function arriving(response: Response, path: string, pin: string) {
  if (response.status !== 409 && !(response.ok && path === "/api/me")) return false
  const body: unknown = await response.clone().json().catch(() => null)
  if (!record(body)) return false
  if (response.status === 409) return body.status === "stale"
  const known = parts(pin), org = record(body.organization) ? body.organization.id : ""
  const roles = Array.isArray(body.roles) ? body.roles.map(String).sort() : []
  return body.standing !== "inactive" && body.revision !== known[4] && JSON.stringify([body.principal, org, body.environmentId, roles, body.sessionPin]) ===
    JSON.stringify([known[0], known[1], known[2], known[3], known[5]])
}

export async function throughRelease<T>(send: Send, pin: string, read: (send: Send) => Promise<T>, missing: (value: T) => boolean,
  now = Date.now, wait = (ms: number): Promise<unknown> => new Promise(done => setTimeout(done, ms))): Promise<T> {
  asked = pin
  const until = now() + longest
  const listening: Send = async (path, init) => {
    const response = await send(path, init)
    if (await arriving(response, path, pin)) heard = { pin, at: now() }
    return response
  }
  for (let pause = firstPause;; pause = Math.min(pause * 2, longestPause)) {
    const begun = now()
    const [value, error] = await read(listening).then(value => [value, undefined] as const, (error: unknown) => [undefined, { error }] as const)
    const again = (error || missing(value as T)) && heard.pin === pin && heard.at >= begun && asked === pin && now() < until
    if (again) await wait(pause)
    if (!again || asked !== pin) {
      if (error) throw error.error
      return value as T
    }
  }
}
