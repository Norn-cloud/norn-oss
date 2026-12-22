import { installedAction } from "../exact/installed.ts"
import type { Send } from "../exact/work-session.ts"
import { company } from "./story.ts"

type Values = Parameters<typeof installedAction>[3]
const dated = (day: number) => new Date(day * 86_400_000).toISOString().slice(0, 10)
const amount = (value: number) => (Math.round(value * 100) / 100).toFixed(2)

export function recorder(send: Send) {
  return async (action: string, ids: Record<string, string>, input: Values, key: string) => {
    const result = await installedAction(send, action, ids, input, key)
    if (result.kind !== "committed") throw Error(`${action}: ${result.code}`)
  }
}

const weekly = [22, 26, 24, 30, 41, 47, 18]
const drift = [0, 3, -2, 4, -3, 2, -1, 3]
const planned = [2, 5, 4, 3, 5, 5, 4]

export async function seedStaffing(send: Send, today: number) {
  const act = recorder(send)
  await act("staffing.set_rate", { rate: "main" }, { site: "Pickup counter", visits_per_person: 8, currency: company.currency, shift_cost: "168.00", change_cost: "24.00" }, "rate")
  for (const [at, people] of planned.entries()) await act("staffing.open_day", { day: "day-" + dated(today + at) }, { date: dated(today + at), day: today + at, planned: people, available: 9 }, "open-" + at)
  for (let at = 0; at < 56; at++) {
    const day = today - 56 + at, visits = weekly[at % 7]! + drift[(Math.floor(at / 7) + at % 7 * 3) % 8]!
    await Promise.all(Array.from({ length: visits }, (_, visit) => `v-${day}-${visit}`).map(id => act("staffing.record_visit", { visit: id }, { reference: id, day, day_over: true }, id)))
  }
}

const season = [96, 94, 102, 100, 104, 98, 90, 88, 103, 108, 106, 111]
const book = [
  { line: "wholesale", label: "Wholesale sales", income: true, seen: [0.97, 1.01, 0.99, 1.03, 1.02, 0.98, 1.04], month: (share: number) => Math.round(62000 * share / 100) },
  { line: "counter", label: "Pickup counter sales", income: true, seen: [1.05, 0.92, 0.98, 1.1, 1.02, 1.06, 0.97], month: (share: number) => Math.round(9500 * share / 100) },
  { line: "staff", label: "Staff pay", income: false, seen: [1, 1.01, 1.03, 1.02, 1.05, 1.04, 1.06], month: (share: number) => Math.round(33800 * (1 + (share - 100) / 300)) },
  { line: "delivery", label: "Delivery", income: false, seen: [0.95, 1.04, 1.02, 0.99, 1.08, 1.03, 1.01], month: (share: number) => Math.round(7400 * share / 100) },
  { line: "rent", label: "Rent and power", income: false, seen: [1, 1, 1, 1, 1.02, 1.03, 1.02], month: () => 11200 },
]
const versions = { "Expected": [150, 0, 400, 200, 150], "Busy season": [900, 650, 700, 850, 200], "Slow season": [-1100, -800, 100, -400, 150] }

export async function seedPlanning(send: Send, now: Date) {
  const act = recorder(send)
  for (const [position, { line, label, income, seen, month }] of book.entries()) for (const [at, share] of season.entries()) {
    const closed = at < seen.length
    await act("planning.open_line", { row: `${line}-${at + 1}` }, { line, label, position, income, currency: company.currency, budget: amount(month(share)), closed,
      month: new Date(Date.UTC(now.getUTCFullYear(), now.getUTCMonth() - 7 + at, 1)).toISOString().slice(0, 10), actual: closed ? amount(Math.round(month(share) * seen[at]!)) : "0.00" }, `line-${line}-${at}`)
  }
  for (const [position, [name, changes]] of Object.entries(versions).entries()) {
    await act("planning.open_version", { plan: "plan-" + position }, { name, position }, "version-" + position)
    for (const [at, { line, month }] of book.entries()) {
      const base = season.slice(7).reduce((sum, share) => sum + month(share), 0)
      await act("planning.open_assumption", { plan: "plan-" + position, assumption: `a-${position}-${line}` }, { line, currency: company.currency, base: amount(base), low: -3000, high: 3000, change: changes[at]!,
        forecast: amount(Number((BigInt(base) * BigInt(10_000 + changes[at]!) + 50n) / 100n) / 100) }, `a-${position}-${line}`)
    }
  }
}
