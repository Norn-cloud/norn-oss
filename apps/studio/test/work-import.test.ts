import { afterAll, beforeAll, test } from "bun:test"
import assert from "node:assert/strict"
import { mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { Arbitrary, Effect, between, checkProperty, constantFrom, literals } from "../../../tools/norn-ts/test/property.ts"
import { receivables } from "../exact/receivables.ts"
import { reportKeeper, shownReport } from "../exact/shown-reports.ts"
import { workStream } from "../exact/studio-work-stream.ts"
import { loadQueue, unavailableQueue } from "../exact/work-actions.ts"
import { workSession, type Send } from "../exact/work-session.ts"
import { createWorkspaceTab } from "../exact/workspace-context.ts"
import { compileScreen, openScreen, type Reply } from "./contract-screen.ts"

const contract = `use WorkBoard, WorkApp from "./work.contract"

component App
  state turn = 0
  state selected = ""
  state compact = false
  state shown = false
  state pin = "first"
  action visit(app: string, id: string)
    selected = id
  action back(app: string)
    selected = ""
  action open
    turn = turn + 1
    selected = ""
    pin = "first"
    shown = true
  action repin(next: string)
    pin = next
  action leave
    shown = false
  action fit(narrow: bool)
    compact = narrow
  view
    column
      button press=open testId="open-next"
        text "Next"
      button press=leave testId="leave"
        text "Leave"
      button press=fit(true) testId="narrow"
        text "Narrow"
      button press=fit(false) testId="wide"
        text "Wide"
      button press=repin("second") testId="second-pin"
        text "Second"
      button press=repin("first") testId="first-pin"
        text "First"
      if shown
        WorkBoard(app=WorkApp(id=\`queue-\${turn}\`, title="Queue", accent="", space="", group="", initialFilter="all"), pin=pin, selected=selected, compact=compact, visit=visit, returnToList=back)
`

const places = ["empty queue", "queue", "record", "chosen record"] as const
const outages = ["session outage", "session limit", "record outage", "unreachable host"] as const
const denials = ["signed out", "forbidden", "stale session", "another workspace", "record forbidden", "record stale"] as const
const drops = { "network drop": { kind: "Network", status: 0 }, "timeout": { kind: "Timeout", status: 0 },
  "host restart": { kind: "Response", status: 503 }, "closed stream": { kind: "Response", status: 200 } } as const
const refusals = [401, 403, 409] as const
const dropNames = Object.keys(drops) as (keyof typeof drops)[]
const updates = ["arrival", "partial read", ...outages, "failed read", "recovery", ...dropNames, "requested refresh"] as const
const endings = ["finish", "dismiss", "switch", "revoke", "refused stream", "denied read", "changed pin", "removed record"] as const
type Update = typeof updates[number]
type Fault = typeof outages[number] | typeof denials[number]
type Line = "recorded" | "held" | "unconfirmed"
type Case = {
  readonly place: typeof places[number]; readonly narrow: boolean; readonly lines: readonly Line[]
  readonly previewing: readonly Update[]; readonly reviewing: readonly Update[]; readonly recording: readonly Update[]; readonly settled: readonly Update[]
  readonly ending: typeof endings[number]; readonly early: boolean; readonly nextEmpty: boolean
  readonly denial: typeof denials[number]; readonly refusal: typeof refusals[number]; readonly company: boolean
}
const some = Arbitrary.array(constantFrom(updates), { minLength: 0, maxLength: 2 })
const cases: Arbitrary.Arbitrary<Case> = Arbitrary.all({
  place: constantFrom(places), narrow: literals([true, false]),
  lines: Arbitrary.map(Arbitrary.all({ ready: constantFrom<Line>(["recorded", "unconfirmed"]),
    rest: Arbitrary.array(constantFrom<Line>(["recorded", "held", "unconfirmed"]), { minLength: 0, maxLength: 4 }), at: between(0, 4) }),
  ({ ready, rest, at }) => [...rest.slice(0, at), ready, ...rest.slice(at)]),
  previewing: some, reviewing: some, recording: some, settled: some,
  ending: constantFrom(endings), early: literals([true, false]), nextEmpty: literals([true, false]),
  denial: constantFrom(denials), refusal: constantFrom(refusals), company: literals([true, false]),
})

let home = "", screen: Awaited<ReturnType<typeof openScreen>>
let nextRows: string[] = []
const live = (state: string, sequence: number) => ({ type: "message", data: JSON.stringify({ state, sequence }) })
const deferred = <A>() => Promise.withResolvers<A>()
type StreamEvent = { type: string; data: unknown; kind?: string; status?: number }
type Queue = { rows: string[]; read: "whole" | "partial read" | "failed read" | Fault; sequence: number; lost: boolean; company: boolean; streams: ((event: StreamEvent) => void)[]; asked?: { source: string; answer(value: unknown): void } }
const queues = new Map<string, Queue>()
const queueOf = (page: string) => queues.get(page) ?? (() => {
  const made: Queue = { rows: nextRows, read: "whole", sequence: 1, lost: false, company: false, streams: [] }
  queues.set(page, made)
  return made
})()

const profile = {
  operations: true, principal: "user:sam", organization: { id: "office" }, user: { id: "sam" }, roles: ["collector"], environmentId: "local",
  revision: "1", sessionPin: "current", practice: false, workspaceContext: "v1.private.office", sessionBinding: { revision: "b".repeat(64) }, operationPages: [{
    id: "receivables", title: "Receivables", size: 12, source: "receivables.Receivable", definition: "a".repeat(64), accent: "indigo",
    bindings: [{ action: "receivables.request_evidence", scope: "record", after: "record", roles: ["collector"],
      ids: ["receivable", "request"], inputs: [{ name: "request_code", kind: "text" }, { name: "reason", kind: "text" }] }],
  }],
}
const { pin } = workSession(profile, [receivables])
const statuses: Partial<Record<Fault, readonly [path: string, status: number]>> = {
  "session outage": ["me", 503], "session limit": ["me", 429], "record outage": ["records", 503], "signed out": ["me", 401], forbidden: ["me", 403],
  "stale session": ["me", 409], "record forbidden": ["records", 403], "record stale": ["records", 409],
}
const refusing = (fault: Fault): Send => async path => {
  if (fault === "unreachable host") throw new TypeError("fetch failed")
  const failed = statuses[fault]
  if (failed && failed[0] === (path === "/api/me" ? "me" : "records")) return new Response(null, { status: failed[1] })
  return Response.json(fault === "another workspace" ? { ...profile, revision: "2" } : profile)
}
const origin = "https://studio.example.test"
const companySession = (send: Send) => createWorkspaceTab(send, origin, { setItem() {}, removeItem() {}, getItem: () => JSON.stringify({
  actor: "sam", context: profile.workspaceContext, id: "office", environmentId: "local", accessMode: "member",
  selectionKey: JSON.stringify(["office", "local", "member", origin]), sessionRevision: profile.sessionBinding.revision,
}) }).capture()
const mapped = async () => {
  let mapper: ((event: StreamEvent) => { state: string; sequence: number }) | undefined
  await workStream(async (path, init) => {
    if (path !== "/api/me") mapper = (init as { exactStream?: typeof mapper }).exactStream
    return Response.json(profile)
  }, [receivables], "receivables", pin, "")
  return mapper ?? assert.fail("The live stream has no mapper")
}
const isFault = (read: string): read is Fault => [...outages, ...denials].some(fault => fault === read)
let mapper: Awaited<ReturnType<typeof mapped>>

const answer: Parameters<typeof openScreen>[1] = (source, args, reply): Reply => {
  if (source === "exactPage") return { v: reply({ dir: "ltr" }) }
  if (source === "exactViewport") return { v: reply({}) }
  const queue = queueOf(String(args[0]))
  if (source === "workStream") return { stream: deliver => {
    const { promise, resolve, reject } = deferred<unknown>()
    const hear = (event: StreamEvent) => {
      try {
        const v = reply(mapper(event))
        if (event.type === "message") deliver({ v })
        else resolve({ v })
      } catch (error) { reject(error) }
    }
    queue.streams.push(hear)
    hear(queue.lost ? { type: "error", data: "", ...drops["network drop"] } : live("current", queue.sequence))
    return promise
  } }
  if (source === "workQueue") {
    if (queue.read === "failed read") return { promise: Promise.reject(Error("Queue unavailable")) }
    if (isFault(queue.read)) return { promise: loadQueue(queue.company ? companySession(refusing(queue.read)) : refusing(queue.read), [receivables], "receivables", pin, "", "", 0, "all")
      .then(() => assert.fail("The faulty read succeeded"), unavailableQueue).then(reply) }
    const partial = queue.read === "partial read", id = String(args[2])
    const rows = queue.rows.map(row => ({ id: row, title: "Order " + row, status: "Open" }))
    return { promise: Promise.resolve(reply({
      available: true, title: "Queue", size: 25, end: rows.length, count: rows.length, all: rows.length, sampleImport: true, incomplete: partial,
      imports: !id && !partial, rows, stamp: String(queue.sequence),
      detail: rows.filter(row => row.id === id).map(row => ({ ...row, intake: partial ? "" : "Import statement" })),
    })) }
  }
  if (source === "inspectImport" || source === "recordImport") {
    const { promise, resolve } = deferred<unknown>()
    queue.asked = { source, answer: value => resolve(reply(value as Parameters<typeof reply>[0])) }
    return { promise }
  }
  return { v: reply() }
}

beforeAll(async () => {
  home = await mkdtemp(join(tmpdir(), "norn-work-import-"))
  mapper = await mapped()
  screen = await openScreen(await compileScreen(home, contract), answer)
}, 60_000)
afterAll(async () => {
  screen?.close()
  await rm(home, { recursive: true, force: true })
})

async function play(input: Case) {
  await screen.press("leave")
  await screen.press(input.narrow ? "narrow" : "wide")
  const first = input.place === "empty queue" ? [] : ["R-1", "R-2"], inRecord = input.place.endsWith("record")
  nextRows = [...first]
  await screen.press("open-next")
  const page = [...queues.keys()].at(-1)!, queue = queues.get(page)!
  queue.company = input.company
  const bump = async (state = "current") => {
    queue.sequence++
    for (const hear of queue.streams) hear(live(state, queue.sequence))
    await screen.settle()
  }
  const cut = async (end: { kind: string; status: number }) => {
    queue.lost = true
    for (const hear of queue.streams.splice(0)) hear({ type: "error", data: "", ...end })
    await screen.settle()
  }
  const open = () => reportKeeper()("report", "opened")
  const hidden = (moment: string) => assert(!shownReport("report"), "An opened report stayed " + moment)
  const hold = (moment: string, ids: readonly string[] = ["work-import"]) => {
    for (const id of ids) assert(screen.find(id), `${id} closed ${moment}: ${screen.text()}`)
  }
  const apply = async (moment: string, changes: readonly Update[], ids?: readonly string[]) => {
    for (const change of changes) {
      const checked = !queue.lost && ["session outage", "session limit", "unreachable host"].includes(change)
      if (checked) open()
      if (change in drops) await cut(drops[change as keyof typeof drops])
      else if (change === "requested refresh") await screen.press("work-refresh")
      else {
        if (change === "arrival") queue.rows.unshift("N-" + queue.sequence)
        else queue.read = change === "recovery" ? "whole" : change as Queue["read"]
        await bump()
      }
      if (checked) hidden(`after a ${change} ${moment}`)
      hold(`by a ${change} ${moment}`, ids)
    }
  }
  const respond = async (source: string, value: unknown) => {
    assert.equal(queue.asked?.source, source)
    queue.asked!.answer(value)
    await screen.settle()
  }
  if (input.place === "queue") await screen.press("show-import")
  if (input.place === "chosen record" || (inRecord && input.narrow)) await screen.press("work-R-1")
  if (inRecord) await screen.press("request-import")
  await screen.press("try-sample")
  await apply("while the file was checked", input.previewing)
  const held = input.lines.filter(line => line === "held").length, ready = input.lines.length - held
  const line = (state: string, index: number) => ({ line: String(index + 1), label: "Entry " + (index + 1), state, status: state, reason: `Reason ${index + 1} ${state}` })
  await respond("inspectImport", { proof: "proof", outcome: "", message: "Ready to import", ready, held, rows: input.lines.map((state, index) => line(state === "held" ? state : "ready", index)) })
  hold("after the file was checked", ["work-import", "record-import"])
  await apply("while the rows were reviewed", input.reviewing, ["work-import", "record-import"])
  await screen.press("record-import")
  const count = (state: Line) => input.lines.filter(item => item === state).length
  const created = count("recorded"), unconfirmed = count("unconfirmed")
  if (!inRecord) for (let index = 0; index < created; index++) queue.rows.unshift(`${page}-${index}`)
  if (created && !queue.lost) await bump()
  await apply("while the rows were recorded", input.recording)
  const outcome = held + unconfirmed === 0 ? "recorded" : created ? "partial" : "unconfirmed"
  const result = { outcome, message: "Import checked", created, held, unconfirmed, rows: input.lines.map(line) }
  const reasons = input.lines.map((state, index) => `Reason ${index + 1} ${state}`)
  const gone = (moment: string) => {
    for (const reason of reasons) assert(!screen.text().includes(reason), `${reason} still shown ${moment}`)
    assert(!screen.find("work-import-outcome-" + outcome), "The result is still shown " + moment)
  }
  const switchAway = async () => {
    nextRows = input.nextEmpty ? [] : ["S-1"]
    await screen.press("open-next")
    assert.equal(!!screen.find("work-import"), input.nextEmpty, "Only an empty queue opens on its import")
    assert(!screen.find("record-import"), "The reviewed rows followed to another queue")
    gone("after the switch")
  }
  const closed = async (moment: string) => {
    assert(!screen.find("record-import"), "The reviewed rows stayed " + moment)
    gone(moment)
    queue.read = "whole"
    if (!queue.lost) await bump()
    gone("after a recovery " + moment)
    if (queue.rows.length) assert(!screen.find("work-import"), "An import panel came back after a recovery " + moment)
  }
  const withdraw = async () => {
    if (input.ending === "switch") await switchAway()
    else if (input.ending === "changed pin") {
      queue.lost = false
      await screen.press("second-pin")
      await closed("after the pin changed")
      await screen.press("first-pin")
      gone("after the pin returned")
    } else if (input.ending === "removed record" && inRecord && !queue.lost) {
      queue.rows = queue.rows.filter(row => row !== "R-1")
      queue.read = "partial read"
      await bump()
      hold("while a removed record was only partly readable")
      queue.read = "whole"
      await bump()
      assert(!screen.find("work-import"), "The import stayed after its record was withdrawn")
      assert(screen.text().includes("This record is unavailable"), "Nothing explains the withdrawn record: " + screen.text())
      await closed("after its record was withdrawn")
    } else if (input.ending === "denied read") {
      queue.read = input.denial
      open()
      await screen.press("work-refresh")
      assert(!screen.find("work-import"), "The import stayed after a read reported " + input.denial)
      hidden("after a read reported " + input.denial)
      await closed("after a denied read")
    } else if (input.ending === "revoke" && !queue.lost || input.ending === "refused stream" && !queue.lost) {
      open()
      if (input.ending === "revoke") await bump("revoked")
      else await cut({ kind: "Response", status: input.refusal })
      assert(!screen.find("work-import"), "The import stayed after access was withdrawn")
      hidden("after access was withdrawn")
      gone("after access was withdrawn")
    } else return false
    return true
  }
  if (input.early && await withdraw()) {
    await respond("recordImport", result)
    return gone("after a late reply")
  }
  await respond("recordImport", result)
  const shown = ["work-import", "work-import-outcome-" + outcome, ...input.lines.map((_, index) => "import-row-" + (index + 1)), ...created ? ["work-finish-import"] : []]
  const complete = (moment: string) => {
    hold(moment, shown)
    for (const reason of reasons) assert(screen.text().includes(reason), `${reason} missing ${moment}: ${screen.text()}`)
  }
  complete("when the reply arrived")
  await apply("after the reply", input.settled, shown)
  complete("after the last refresh")
  const exit = input.ending === "finish" ? "work-finish-import" : "work-close-import"
  if ((input.ending === "finish" || input.ending === "dismiss") && screen.find(exit)) {
    await screen.press(exit)
    assert(!screen.find("work-import"), "The import stayed after the person closed it: " + screen.text())
    if (!queue.lost) await bump()
    assert(!screen.find("work-import"), "A refresh reopened the closed import")
    return gone("after the person closed it")
  }
  if (!await withdraw()) await switchAway()
}

test("a started import keeps its panel and every row outcome through live refreshes until the person or access ends it", () =>
  Effect.runPromise(checkProperty("imports end by choice", cases, input => Effect.promise(() => play(input)), { runs: 400, seed: 20261226 })), 120_000)
