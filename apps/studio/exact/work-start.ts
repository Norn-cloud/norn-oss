import type { Send } from "./work-session.ts"

export type StartPart = { path: string; status: number; body: string }
export const startPath = "/api/work/start"
export const startFormat = "norn-work-start/1"
export const namesPath = "/api/work/people?id="
export const namesPerRead = 40
const life = 20_000
const longestWait = 8_000

export const limited = (ms: number): { signal?: AbortSignal } => typeof AbortSignal.timeout === "function" ? { signal: AbortSignal.timeout(ms) } : {}

const record = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value)

function startParts(value: unknown): StartPart[] {
  if (!record(value) || value.format !== startFormat || !Array.isArray(value.parts) || value.parts.length > 64) throw Error("Invalid start answer")
  return value.parts.map(part => {
    if (!record(part) || typeof part.path !== "string" || typeof part.status !== "number" || typeof part.body !== "string") throw Error("Invalid start answer")
    return { path: part.path, status: part.status, body: part.body }
  })
}

function readAge(address: string, asked: number) {
  const entry = performance.getEntriesByName(address, "resource").at(-1) as PerformanceResourceTiming | undefined
  return performance.now() - (entry?.requestStart || entry?.fetchStart || asked)
}

const sessionOf = (part: StartPart | undefined) => {
  if (part?.status !== 200) return ""
  const me: unknown = JSON.parse(part.body)
  return record(me) ? JSON.stringify([me.sessionPin, me.revision]) : ""
}

const idsOf = (path: string) => new URLSearchParams("id=" + path.slice(namesPath.length)).getAll("id")

function namesFrom(parts: readonly StartPart[], path: string) {
  const wanted = idsOf(path), read = parts.filter(part => part.path.startsWith(namesPath))
  const asked = new Set(read.flatMap(part => idsOf(part.path)))
  if (!wanted.length || !wanted.every(id => asked.has(id))) return null
  const answers = read.map(part => JSON.parse(part.body) as unknown).filter(record)
  const names: Record<string, unknown> = Object.assign({}, ...answers.map(answer => record(answer.names) ? answer.names : {}))
  return Response.json({ ...answers[0], names: Object.fromEntries(wanted.filter(id => Object.hasOwn(names, id)).map(id => [id, names[id]])) })
}

export function startingSend(send: Send): { send: Send; speak: (locale: string) => void } {
  let locale = "en", started = false
  let held: Promise<{ parts: StartPart[]; session: string; until: number } | null> | undefined
  const start = async () => {
    const asked = performance.now()
    try {
      const response = await send(startPath + "?locale=" + encodeURIComponent(locale), { cache: "no-store", credentials: "same-origin", redirect: "error", ...limited(longestWait) })
      if (!response.ok) return null
      const parts = startParts(await response.json())
      return { parts, session: sessionOf(parts[0]), until: Date.now() + life - readAge(response.url, asked) }
    } catch { return null }
  }
  return {
    speak: next => { locale = next },
    send: async (path, init) => {
      if ((init.method ?? "GET") !== "GET") {
        started = true
        held = undefined
        return send(path, init)
      }
      if (!started && path === "/api/me") held = start()
      started = true
      const waiting = held, answer = await waiting
      if (!answer || held !== waiting || answer.until <= Date.now()) return send(path, init)
      const headers = new Headers(init.headers)
      const own = path === "/api/me" || JSON.stringify([headers.get("x-norn-session"), headers.get("x-norn-revision")]) === answer.session
      const names = own && path.startsWith(namesPath) ? namesFrom(answer.parts, path) : null
      if (names) return names
      const index = own ? answer.parts.findIndex(part => part.path === path) : -1
      if (index < 0) return send(path, init)
      const [part] = answer.parts.splice(index, 1)
      return new Response(part!.body, { status: part!.status, headers: { "content-type": "application/json" } })
    },
  }
}
