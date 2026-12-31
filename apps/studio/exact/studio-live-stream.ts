import { LIVE_CHANGES_PROTOCOL, LiveClient, type LiveOptions, type LiveSnapshot } from "@norn/sdk/live"

export type LiveScope = { org: string; env: string; revision: string; session: string }
export type VisibleRead = { kind: "room" | "thread" | "page"; path: string }
export type StudioUpdate =
  | { state: "current"; answers: ReadonlyMap<string, LiveSnapshot> }
  | { state: "behind" | "offline" | "revoked" | "closed" }

export function followStudio(
  scope: LiveScope,
  visible: readonly VisibleRead[],
  publish: (update: StudioUpdate) => void,
  options: Pick<LiveOptions, "connect" | "schedule" | "delay"> & { origin: string; mounted: boolean },
) {
  const { org, env, revision, session } = scope
  const origin = new URL(options.origin)
  if (!["http:", "https:"].includes(origin.protocol) || ![org, env, revision, session].every(v => v.trim()))
    throw Error("Invalid live scope")
  const query = new URLSearchParams({ orgId: org, environmentId: env })
  const paths = visible.map(({path}) => {
    const target = new URL(path, origin)
    if (target.origin !== origin.origin || !/^\/v1\/(?:objects\/[^/]+(?:\/[^/]+)?|views\/[^/]+)$/.test(target.pathname) ||
        target.hash || target.searchParams.has("orgId") || target.searchParams.has("environmentId"))
      throw Error("Invalid live read")
    return target.pathname + target.search + (target.search ? "&" : "?") + query
  })
  if (!paths.length || paths.length > 64 || new Set(paths).size !== paths.length) throw Error("Invalid visible window")
  const url = new URL((options.mounted ? "/work" : "") + "/api/host/v1/subscribe", origin)
  url.protocol = origin.protocol === "https:" ? "wss:" : "ws:"
  url.search = new URLSearchParams({ ...Object.fromEntries(query), session, revision }).toString()
  const answers = new Map<string, readonly [string, LiveSnapshot]>()
  const stops = new Map<string, () => void>()
  let access: string | undefined
  let closed = false
  function clear(state: "closed" | "revoked") {
    if (closed) return
    closed = true
    answers.clear()
    for (const stop of stops.values()) stop()
    stops.clear()
    publish({state})
  }
  const client = new LiveClient({
    url: () => url.href,
    connect: options.connect ?? (target => new WebSocket(target, [LIVE_CHANGES_PROTOCOL])),
    ...(options.schedule && {schedule: options.schedule}),
    ...(options.delay && {delay: options.delay}),
    onAccess(value) {
      const current = JSON.stringify([value.scope, value.model])
      if (access !== undefined && access !== current) clear("revoked")
      access = current
    },
    onRefused() { clear("revoked") },
    onState(state) {
      if (!closed && (state === "connecting" || state === "unavailable")) {
        answers.clear()
        publish({state:"offline"})
      }
    },
  })
  function follow(path: string) {
    stops.set(path, client.subscribe(path, snapshot => {
      if (closed) return
      if (snapshot.status !== 200 || snapshot.at === undefined || snapshot.body == null) return clear("revoked")
      answers.set(path, [path, snapshot])
      if (answers.size !== paths.length) return
      const entries = Array.from(answers.values())
      let current: ReadonlyMap<string, LiveSnapshot> | undefined
      publish({state:"current", get answers() { return current ??= new Map(entries) }})
    }, {
      onStale() { answers.delete(path) },
      onBehind(since) {
        if (closed || since === null) return
        answers.delete(path)
        publish({state:"behind"})
        if (closed) return
        stops.get(path)?.()
        follow(path)
      },
    }))
  }
  paths.forEach(follow)
  return { close: () => clear("closed"), refresh: () => client.check(), renew: (token:string) => client.renew(token) }
}

export type Triage = { generation: number } & (
  | { state: "inbox" | "working" | "settled" }
  | { state: "snoozed"; due: number }
)
type TriageChange = { kind: "resume" | "work" | "settle" } | { kind: "snooze"; due: number } |
  { kind: "wake"; generation: number }

export function triage(current: Triage, change: TriageChange, now: number): Triage {
  if (current.state === "settled") throw Error("Already settled")
  const generation = current.generation + 1
  if (!Number.isSafeInteger(generation) || generation < 1 || !Number.isSafeInteger(now)) throw Error("Invalid timer")
  switch (change.kind) {
    case "settle": return {state:"settled", generation}
    case "work": return {state:"working", generation}
    case "snooze":
      if (!Number.isSafeInteger(change.due) || change.due <= now) throw Error("Invalid deadline")
      return {state:"snoozed", generation, due:change.due}
    case "wake":
      if (current.state !== "snoozed" || current.generation !== change.generation || now < current.due)
        throw Error("Inactive wake")
      return {state:"inbox", generation}
    case "resume": return {state:"inbox", generation}
  }
}

export function visibleTriage(personal: Triage | undefined, settled: boolean): Triage {
  const current = personal ?? {state:"inbox", generation:0}
  return settled && current.state !== "settled" ? triage(current, {kind:"settle"}, 0) : current
}

export function scheduleWake(record: Triage, deliver: (generation: number) => void, now = Date.now) {
  if (record.state !== "snoozed") return () => {}
  const { due, generation } = record
  let timer: ReturnType<typeof setTimeout>
  function arm() {
    const remaining = due - now()
    if (remaining <= 0) return deliver(generation)
    timer = setTimeout(arm, Math.min(remaining, 2_147_483_647))
  }
  arm()
  return () => clearTimeout(timer)
}
