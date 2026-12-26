import { afterAll, beforeAll, test } from "bun:test"
import assert from "node:assert/strict"
import { mkdtemp, rm } from "node:fs/promises"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { Arbitrary, Effect, between, checkProperty, constantFrom, literals } from "../../../tools/norn-ts/test/property.ts"
import { compileScreen, openScreen, type Reply } from "./contract-screen.ts"

const contract = `use WorkBoard, WorkApp from "./work.contract"

component App
  state turn = 0
  state selected = ""
  state compact = false
  state shown = false
  action visit(app: string, id: string)
    selected = id
  action back(app: string)
    selected = ""
  action open
    turn = turn + 1
    selected = ""
    shown = true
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
      if shown
        WorkBoard(app=WorkApp(id=\`queue-\${turn}\`, title="Queue", accent="", space="", group="", initialFilter="all"), pin="pin", selected=selected, compact=compact, visit=visit, returnToList=back)
`

const places = ["empty queue", "queue", "record", "chosen record"] as const
const updates = ["arrival", "partial read", "unreadable", "failed read", "recovery", "lost connection", "requested refresh"] as const
const endings = ["finish", "dismiss", "switch", "revoke"] as const
type Update = typeof updates[number]
type Line = "recorded" | "held" | "unconfirmed"
type Case = {
  readonly place: typeof places[number]; readonly narrow: boolean; readonly lines: readonly Line[]
  readonly previewing: readonly Update[]; readonly reviewing: readonly Update[]; readonly recording: readonly Update[]; readonly settled: readonly Update[]
  readonly ending: typeof endings[number]; readonly early: boolean; readonly nextEmpty: boolean
}
const some = Arbitrary.array(constantFrom(updates), { minLength: 0, maxLength: 2 })
const cases: Arbitrary.Arbitrary<Case> = Arbitrary.all({
  place: constantFrom(places), narrow: literals([true, false]),
  lines: Arbitrary.map(Arbitrary.all({ ready: constantFrom<Line>(["recorded", "unconfirmed"]),
    rest: Arbitrary.array(constantFrom<Line>(["recorded", "held", "unconfirmed"]), { minLength: 0, maxLength: 4 }), at: between(0, 4) }),
  ({ ready, rest, at }) => [...rest.slice(0, at), ready, ...rest.slice(at)]),
  previewing: some, reviewing: some, recording: some, settled: some,
  ending: constantFrom(endings), early: literals([true, false]), nextEmpty: literals([true, false]),
})

let home = "", screen: Awaited<ReturnType<typeof openScreen>>
let nextRows: string[] = []
const deferred = <A>() => Promise.withResolvers<A>()
type Queue = { rows: string[]; read: "whole" | "partial read" | "unreadable" | "failed read"; sequence: number; lost: boolean; streams: { tell(state: string, sequence: number): void; fail(): void }[]; asked?: { source: string; answer(value: unknown): void } }
const queues = new Map<string, Queue>()
const queueOf = (page: string) => queues.get(page) ?? (() => {
  const made: Queue = { rows: nextRows, read: "whole", sequence: 1, lost: false, streams: [] }
  queues.set(page, made)
  return made
})()

const answer: Parameters<typeof openScreen>[1] = (source, args, reply): Reply => {
  if (source === "exactPage") return { v: reply({ dir: "ltr" }) }
  if (source === "exactViewport") return { v: reply({}) }
  const queue = queueOf(String(args[0]))
  if (source === "workStream") return { stream: deliver => {
    const { promise, reject } = deferred<never>()
    queue.streams.push({ tell: (state, sequence) => deliver({ v: reply({ state, sequence }) }), fail: () => reject(Error("Connection lost")) })
    if (queue.lost) reject(Error("Connection lost"))
    else deliver({ v: reply({ state: "current", sequence: queue.sequence }) })
    return promise
  } }
  if (source === "workQueue") {
    if (queue.read === "failed read") return { promise: Promise.reject(Error("Queue unavailable")) }
    if (queue.read === "unreadable") return { promise: Promise.resolve(reply({ available: false, incomplete: true })) }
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
  const bump = async (state = "current") => {
    queue.sequence++
    for (const stream of queue.streams) stream.tell(state, queue.sequence)
    await screen.settle()
  }
  const hold = (moment: string, ids: readonly string[] = ["work-import"]) => {
    for (const id of ids) assert(screen.find(id), `${id} closed ${moment}: ${screen.text()}`)
  }
  const apply = async (moment: string, changes: readonly Update[], ids?: readonly string[]) => {
    for (const change of changes) {
      if (change === "lost connection") {
        queue.lost = true
        for (const stream of queue.streams.splice(0)) stream.fail()
        await screen.settle()
      } else if (change === "requested refresh") await screen.press("work-refresh")
      else {
        if (change === "arrival") queue.rows.unshift("N-" + queue.sequence)
        else queue.read = change === "recovery" ? "whole" : change
        await bump()
      }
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
  if (input.early && input.ending === "switch") {
    await switchAway()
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
  if (input.ending === "revoke" && !queue.lost) {
    await bump("revoked")
    assert(!screen.find("work-import"), "The import stayed after access was withdrawn")
    return gone("after access was withdrawn")
  }
  const exit = input.ending === "finish" ? "work-finish-import" : "work-close-import"
  if ((input.ending === "finish" || input.ending === "dismiss") && screen.find(exit)) {
    await screen.press(exit)
    assert(!screen.find("work-import"), "The import stayed after the person closed it: " + screen.text())
    if (!queue.lost) await bump()
    assert(!screen.find("work-import"), "A refresh reopened the closed import")
    return gone("after the person closed it")
  }
  await switchAway()
}

test("a started import keeps its panel and every row outcome through live refreshes until the person or access ends it", () =>
  Effect.runPromise(checkProperty("imports end by choice", cases, input => Effect.promise(() => play(input)), { runs: 150, seed: 20261226 })), 120_000)
