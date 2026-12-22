import { expect, test } from "bun:test"
import { createClientStore, type Ask, type Send } from "../exact/client-store.ts"
import { loadInbox, loadQueue } from "../exact/work-actions.ts"
import { workSession } from "../exact/work-session.ts"
import { receivables } from "../exact/receivables.ts"
import type { WorkPage } from "../exact/work-pages.ts"

type Person = { id: string; pin: string; roles?: string[] }
const account = ({ id, pin, roles = ["collector"] }: Person) => ({ user: { id }, sessionPin: pin, roles, accountTag: "tag-" + pin + roles.join() })
const tick = () => new Promise(done => setTimeout(done, 0))
function gate<T>() {
  let open!: (value: T) => void, fail!: (error: Error) => void
  const promise = new Promise<T>((done, reject) => { open = done; fail = reject })
  return { promise, open, fail }
}
function pair() {
  const ends: { postMessage(message: unknown): void; onmessage: ((event: never) => unknown) | null }[] = []
  const end = () => {
    const self: (typeof ends)[number] = { onmessage: null, postMessage: message => {
      for (const other of ends) if (other !== self) other.onmessage?.({ data: message } as never)
    } }
    ends.push(self)
    return self
  }
  return [end(), end()] as const
}
function bench(person: Person = { id: "sam", pin: "one" }, options: Parameters<typeof createClientStore>[0] = {}) {
  let clock = 1000
  const state = { person, status: 200, tagged: true, calls: [] as string[], value: "first", hold: undefined as Promise<unknown> | undefined }
  const store = createClientStore({ now: () => clock, ...options })
  const wire = store.watch(async (path, init) => {
    state.calls.push((init.method ?? "GET") + " " + path)
    const { person, status, value, tagged } = state
    if (path !== "/api/me") await state.hold
    if (status !== 200) return new Response(null, { status })
    if (path === "/api/me") return Response.json(account(person))
    return Response.json({ value }, { headers: tagged ? { "x-norn-account": account(person).accountTag } : {} })
  })
  const read = (owner = "one", key = "queue", fresh = false): Ask<{ value: string; held: boolean }> => ({
    owner, key: [key], mark: (value, held) => ({ ...value, held }),
    load: async () => {
      const send = store.reader(wire, fresh)
      const me = async () => {
        const response = await send("/api/me", {})
        if (!response.ok) throw Error("Session expired")
        if ((await response.json()).sessionPin !== owner) throw Error("Workspace changed")
      }
      await me()
      const response = await send("/api/host/" + key, { headers: { "x-norn-session": owner } })
      if (!response.ok) throw Error("Unavailable")
      const { value } = await response.json()
      await me()
      return { value, held: false }
    },
  })
  return { store, wire, read, state, pass: (ms: number) => { clock += ms }, count: (path: string) => state.calls.filter(call => call.endsWith(path)).length }
}

test("a return visit shows the last answer at once and one refresh lands behind it", async () => {
  const { store, read, state, count } = bench()
  expect(await store.show(read())).toEqual({ value: "first", held: false })
  state.value = "second"
  expect(store.show(read())).toEqual({ value: "first", held: true })
  expect(await store.show(read())).toEqual({ value: "second", held: false })
  expect(count("/api/host/queue")).toBe(2)
  expect(count("/api/me")).toBe(1)
})

test("the account is read once a minute when the server confirms each answer, and after every answer when it does not", async () => {
  const { store, read, state, count, pass } = bench()
  for (const key of ["a", "b", "c"]) await store.show(read("one", key))
  expect(count("/api/me")).toBe(1)
  state.tagged = false
  await store.show(read("one", "d"))
  expect(count("/api/me")).toBe(2)
  state.tagged = true
  pass(60_000)
  await store.show(read("one", "e"))
  expect(count("/api/me")).toBe(3)
  await store.show(read("one", "f", true))
  expect(count("/api/me")).toBe(5)
})

test("an answer for another person is refused and everything held is dropped", async () => {
  const { store, read, state } = bench()
  await store.show(read())
  await store.show(read("one", "other"))
  state.person = { id: "kim", pin: "two" }
  await expect(store.show(read("one", "third"))).rejects.toThrow("Workspace changed")
  expect(store.size).toBe(1)
  await expect(store.show(read()) as Promise<unknown>).rejects.toThrow("Workspace changed")
})

test("a role change on the same session is another account", async () => {
  const { store, read, state } = bench()
  await store.show(read())
  state.person = { id: "sam", pin: "one", roles: ["collector", "approver"] }
  await store.show(read("one", "other"))
  expect(store.show(read())).toBeInstanceOf(Promise)
})

for (const status of [401, 403]) test(`access revoked with ${status} drops every held answer and nothing late comes back`, async () => {
  const { store, read, state } = bench()
  await store.show(read())
  const late = gate<void>()
  state.hold = late.promise
  const slow = store.show(read("one", "slow")) as Promise<unknown>
  await tick()
  state.hold = undefined
  state.status = status
  expect(store.show(read())).toMatchObject({ held: true })
  await expect(store.show(read())).rejects.toThrow("Unavailable")
  expect(store.size).toBe(0)
  late.open()
  state.status = 200
  await slow
  expect(store.show(read("one", "slow"))).toBeInstanceOf(Promise)
})

test("signing out clears both tabs before the request leaves and again when it ends", async () => {
  const [left, right] = pair()
  const first = bench(undefined, { channel: left }), second = bench(undefined, { channel: right })
  await first.store.show(first.read())
  await second.store.show(second.read())
  const leaving = first.wire("/api/auth/sign-out", { method: "POST" })
  expect([first.store.size, second.store.size]).toEqual([0, 0])
  const during = second.store.show(second.read())
  await leaving
  await during
  expect(second.store.show(second.read())).toBeInstanceOf(Promise)
})

test("one tab changing person leaves nothing of the earlier person in another", async () => {
  const [left, right] = pair()
  const first = bench(undefined, { channel: left }), second = bench(undefined, { channel: right })
  await second.store.show(second.read())
  second.state.person = { id: "kim", pin: "two" }
  await first.wire("/api/workspaces/practice/activate", { method: "POST" })
  expect(second.store.size).toBe(0)
  await expect(second.store.show(second.read())).rejects.toThrow("Workspace changed")
  expect(await second.store.show(second.read("two"))).toMatchObject({ held: false })
})

test("an older answer that arrives last never replaces a newer one", async () => {
  const store = createClientStore()
  const loads = [gate<{ value: string }>(), gate<{ value: string }>()]
  let next = 0
  const ask: Ask<{ value: string; held?: boolean }> = { owner: "one", key: ["queue"], load: () => loads[next++]!.promise, mark: (value, held) => ({ ...value, held }) }
  const older = store.show(ask) as Promise<unknown>
  await store.watch(async () => new Response())("/api/host/v2/actions/approve", { method: "POST" })
  const newer = store.show(ask) as Promise<unknown>
  loads[1]!.open({ value: "new" })
  expect(await newer).toEqual({ value: "new", held: false })
  loads[0]!.open({ value: "old" })
  await older
  expect(store.show({ ...ask, load: () => new Promise(() => {}) })).toEqual({ value: "new", held: true })
})

test("an answer with a lower record version does not replace the version on screen", async () => {
  const store = createClientStore()
  const answers = [{ version: 4 }, { version: 3 }, { version: 5 }]
  const ask: Ask<{ version: number; held?: boolean }> = { owner: "one", key: ["record"], load: async () => answers.shift()!,
    mark: (value, held) => ({ ...value, held }), versions: value => ({ record: value.version }) }
  expect(await store.show(ask)).toEqual({ version: 4, held: false })
  expect(store.show(ask)).toEqual({ version: 4, held: true })
  expect(await store.show(ask)).toEqual({ version: 4, held: false })
  store.show(ask)
  expect(await store.show(ask)).toEqual({ version: 5, held: false })
})

test("any write drops held answers, and a read that began before it is not kept", async () => {
  const { store, wire, read, state } = bench()
  await store.show(read())
  await wire("/api/host/v2/actions/approve/preflight", { method: "POST" })
  expect(store.show(read())).toMatchObject({ held: true })
  await store.show(read())
  const wait = gate<void>()
  state.hold = wait.promise
  const early = store.show(read("one", "early")) as Promise<unknown>
  await tick()
  state.hold = undefined
  await wire("/api/host/v2/actions/approve", { method: "POST" })
  wait.open()
  await early
  expect(store.show(read())).toBeInstanceOf(Promise)
  expect(store.show(read("one", "early"))).toBeInstanceOf(Promise)
})

test("identical reads in flight share one request and a second click asks once", async () => {
  const { store, wire, read, count } = bench()
  const [first, second] = [store.reader(wire), store.reader(wire)]
  const answers = await Promise.all([first("/api/host/x", {}), second("/api/host/x", {}), second("/api/host/x", { headers: { "x-norn-session": "other" } })])
  expect(await Promise.all(answers.map(answer => answer.json()))).toEqual([{ value: "first" }, { value: "first" }, { value: "first" }])
  expect(count("/api/host/x")).toBe(2)
  await Promise.all([store.show(read()), store.show(read())])
  expect(count("/api/host/queue")).toBe(1)
})

test("a page asked for ahead of a click is loaded once and the click uses that answer", async () => {
  const { store, read, state, count, pass } = bench()
  await Promise.all([store.ahead(read()), store.ahead(read())])
  expect(store.show(read())).toEqual({ value: "first", held: false })
  expect(count("/api/host/queue")).toBe(1)
  const wait = gate<void>()
  state.hold = wait.promise
  const warming = store.ahead(read())
  expect(store.show(read())).toEqual({ value: "first", held: true })
  wait.open()
  await warming
  expect(store.show(read())).toEqual({ value: "first", held: false })
  await store.ahead(read())
  pass(3000)
  expect(store.show(read())).toEqual({ value: "first", held: true })
})

test("a failed read is never kept, an old one expires, and the store stays small", async () => {
  const { store, read, state, pass } = bench()
  await store.show(read())
  state.status = 500
  store.show(read())
  await expect(store.show(read()) as Promise<unknown>).rejects.toThrow("Unavailable")
  state.status = 200
  expect(await store.show(read())).toEqual({ value: "first", held: false })
  pass(300_000)
  expect(store.show(read())).toBeInstanceOf(Promise)
  await tick()
  for (let index = 0; index < 60; index++) await store.show(read("one", "page" + index))
  expect(store.size).toBeLessThanOrEqual(49)
})

const work: WorkPage = { id: "receivables", title: "Receivables", size: 12, source: "receivables.Receivable", definition: "a".repeat(64), accent: "indigo",
  bindings: [{ action: "receivables.request_evidence", scope: "record", after: "record", roles: ["collector"], ids: ["receivable", "request"],
    inputs: [{ name: "request_code", kind: "text" }, { name: "reason", kind: "text" }] }] }
test("a Work queue asks for the account once when the gateway confirms it, and again when any answer is unconfirmed", async () => {
  const me = { operations: true, principal: "user:sam", organization: { id: "office" }, user: { id: "sam" }, roles: ["collector"], environmentId: "local",
    practice: false, revision: "r1", sessionPin: "one", operationPages: [work], accountTag: "tag" }
  const pin = workSession(me, [receivables]).pin
  let reads = 0, tagged = (_path: string) => true
  const store = createClientStore()
  const wire: Send = store.watch(async path => {
    if (path === "/api/me") { reads++; return Response.json(me) }
    const type = /objects\/([^?]+)/.exec(path)![1]
    return Response.json({ objectType: type, records: [], quarantineCount: 0, total: { count: 0, approximate: false }, next: null },
      { headers: tagged(path) ? { "x-norn-account": "tag" } : {} })
  })
  expect((await loadQueue(store.reader(wire), [receivables], "receivables", pin, "", "", 0, "all")).available).toBe(true)
  await loadInbox(store.reader(wire), [receivables], pin)
  expect(reads).toBe(1)
  let one = true
  tagged = () => one && (one = false, true)
  await loadQueue(store.reader(wire), [receivables], "receivables", pin, "", "", 0, "all")
  expect(reads).toBe(2)
})
