import * as Schema from "effect/Schema"
import type { AssignProblem, AssignResult } from "../exact/assign-plan.ts"
import { decodeStrict } from "../exact/studio-schema.ts"

const within = (minimum: number, maximum: number) => Schema.Int.check(Schema.isBetween({ minimum, maximum }))
const Person = within(0, 39), Skill = within(0, 7), Shift = within(0, 3), Weekday = within(0, 6), Minute = within(0, 20160), Weight = within(0, 100)
const few = <S extends Schema.Constraint>(item: S, most: number) => Schema.Array(item).check(Schema.isMaxLength(most))
const Cell = Schema.Struct({ person: Person, place: within(0, 95) })
export const AssignProblemSchema = Schema.Struct({
  people: few(Schema.Struct({ number: Person, contract: within(0, 10080), most: within(0, 10080), nights: within(0, 7), rate: Schema.NullOr(within(1, 10000000)), earliest: Minute, latest: Minute }), 40),
  places: few(Schema.Struct({ day: Weekday, shift: Shift, starts: Minute, ends: Minute, skill: Skill }), 96),
  skills: few(Schema.Struct({ person: Person, skill: Skill }), 320),
  away: few(Schema.Struct({ person: Person, day: within(0, 7) }), 320),
  offs: few(Schema.Struct({ person: Person, weekday: Weekday, shift: Shift }), 320),
  wishes: few(Schema.Struct({ person: Person, want: Schema.Boolean, weekday: Schema.NullOr(Weekday), shift: Schema.NullOr(Shift), strength: Weight }), 200),
  base: few(Cell, 96), locked: few(Cell, 96),
  rest: within(0, 2880), nightShift: Shift, nightBonus: within(0, 10000), overtime: within(0, 20000), maxChanges: Schema.NullOr(within(0, 96)),
})

const seconds = 20, grace = 5000, most = 2
type Answer = { ok: true; result: AssignResult } | { ok: false; status: "invalid" | "busy" | "failed"; code: number }

export function readProblem(bytes: Uint8Array): AssignProblem {
  const problem = decodeStrict(AssignProblemSchema, JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes))) as AssignProblem
  const people = new Set(problem.people.map(person => person.number))
  if (!problem.places.length || people.size !== problem.people.length || problem.places.some(place => place.starts >= place.ends) ||
    [...problem.base, ...problem.locked].some(cell => !people.has(cell.person) || !problem.places[cell.place])) throw Error("Invalid schedule problem")
  return problem
}

export function assignService() {
  const running = new Set<string>()
  return {
    async solve(user: string, bytes: Uint8Array): Promise<Answer> {
      let problem: AssignProblem
      try { problem = readProblem(bytes) } catch { return { ok: false, status: "invalid", code: 400 } }
      if (running.has(user) || running.size >= most) return { ok: false, status: "busy", code: 429 }
      running.add(user)
      const worker = new Worker(new URL(import.meta.path.endsWith(".ts") ? "./assign-worker.ts" : "./assign-worker.js", import.meta.url).href)
      let timer: ReturnType<typeof setTimeout> | undefined
      try {
        return await new Promise<Answer>(done => {
          const failed = () => done({ ok: false, status: "failed", code: 503 })
          timer = setTimeout(failed, seconds * 1000 + grace)
          worker.onmessage = (event: MessageEvent<{ ok: boolean; result: AssignResult }>) => event.data.ok ? done({ ok: true, result: event.data.result }) : failed()
          worker.onerror = failed
          worker.postMessage({ problem, seconds })
        })
      } finally {
        clearTimeout(timer)
        worker.terminate()
        running.delete(user)
      }
    },
  }
}
