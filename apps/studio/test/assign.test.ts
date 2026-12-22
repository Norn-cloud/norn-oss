import { expect, test } from "bun:test"
import { previewSchedule } from "../exact/assign.ts"
import { assignService } from "../scripts/assign-service.ts"

const places = [0, 1].flatMap(day => [0, 1, 2].map(shift => ({ day, shift, starts: day * 1440 + 360 + shift * 480, ends: day * 1440 + 840 + shift * 480, skill: 0 })))
const week = (id: string, monday: string, firstDay: number, more = {}) => ({ id, monday, firstDay, revision: 1, stage: "published", places, rides: [0, 1].map(day => ({ day, shift: 2 })), proposal: [], published: [], gaps: [], gapReason: "", returned: "", by: "", at: "", ...more })
const book = (more = {}, open = {}) => JSON.stringify({
  site: { id: "main", name: "Main site", rest: 660, nightShift: 2, lateFrom: 1350, nightMore: 20, overtimeMore: 50, shifts: [{ en: "Early", ar: "صباحية", starts: 360, ends: 840 }, { en: "Late", ar: "مسائية", starts: 840, ends: 1320 }, { en: "Night", ar: "ليلية", starts: 1320, ends: 1800 }],
    skillNames: [{ en: "Packing", ar: "تعبئة" }], skills: [0, 1, 2].map(person => ({ person, skill: 0 })), away: [{ person: 2, day: 107 }], offs: [] },
  weeks: [week("w0", "2026-12-21", 100), week("w1", "2026-12-28", 107, { stage: "open", ...open }), week("w2", "2027-01-04", 114)],
  people: ["Ana Cruz", "Omar Said", "Lena Vogt"].map((name, number) => ({ id: "p" + number, number, name, nameAr: name, contract: 960, most: 1440, nights: 1 })),
  wishes: [], pay: [], currency: "", seesPay: false, can: ["send"], actor: "user:sam", names: { "user:sam": "Sam" }, ...more,
})
const ask = (more = {}) => ({ week: "w1", chosen: "", cells: "", out: [], most: -1, answer: "", reason: "", from: "", days: 7, locale: "en",
  words: { open: "Open places", away: "Not available", cost: "Cost", changes: "Changes", plan: "Schedule", broken: "Breaks a rule", counts: "People on shift" }, ...more })

test("a schedule shows open places, cover for each shift and who is not available", () => {
  const plan = previewSchedule(book(), ask({ cells: "0.0 1.1" }))
  expect(plan.shown.open).toBe(4)
  expect(plan.schedule.rows.map(row => row.label)).toEqual(["Open places", "Ana Cruz", "Omar Said", "Lena Vogt"])
  expect(plan.schedule.rows[3]!.cells[0]!.closed).toBe("Not available")
  expect(plan.schedule.days[0]).toMatchObject({ have: 2, need: 3, short: 1 })
  expect(plan.schedule.shifts.map(shift => [shift.label, shift.seats[0]!.have, shift.seats[0]!.need])).toEqual([["Early", 1, 1], ["Late", 1, 1], ["Night", 0, 1]])
})

test("one day and two weeks show the right dates, and the next week can’t be moved", () => {
  const day = previewSchedule(book(), ask({ cells: "0.0", from: "2026-12-29", days: 1 })).schedule, two = previewSchedule(book(), ask({ cells: "0.0", days: 14 })).schedule
  expect([day.from, day.days.length, day.rows[1]!.limit, two.days.length, two.rows[1]!.limit]).toEqual(["2026-12-29", 1, -1, 14, 2880])
  expect(two.days[7]).toMatchObject({ day: "2027-01-04", have: 0, need: 3 })
  expect(two.rows[0]!.cells[7]!.blocks.every(block => !block.move.length)).toBe(true)
})

test("a hand change that breaks a rule is named with its numbers", () => {
  const plan = previewSchedule(book(), ask({ cells: "0.0 0.2 2.1" }))
  expect(plan.problems.map(item => [item.rule, item.name, item.limit])).toContainEqual(["not_away", "Lena Vogt", "0"])
  expect(plan.problems.find(item => item.rule === "enough_rest")).toMatchObject({ name: "Ana Cruz", limit: "11", hours: "8" })
})

test("a person who can’t see pay gets no cost and a trial can’t be sent", () => {
  const plan = previewSchedule(book(), ask({ cells: "0.0" }))
  expect([plan.shown.cost, plan.paid, plan.seesPay, plan.canSend]).toEqual(["", false, false, true])
  expect(previewSchedule(book(), ask({ cells: "0.0", out: ["1"] })).canSend).toBe(false)
})

test("only someone else can publish a sent week", () => {
  const sent = { stage: "sent", by: "user:sam", at: "2026-12-22T10:00:00Z", proposal: [{ person: 0, place: 0 }] }
  const mine = previewSchedule(book({ can: ["send", "publish", "giveBack"] }, sent), ask()), other = previewSchedule(book({ can: ["publish", "giveBack"], actor: "user:kim" }, sent), ask())
  expect([mine.sentByYou, mine.canPublish, mine.canEdit]).toEqual([true, false, false])
  expect([other.sentByYou, other.canPublish, other.by]).toEqual([false, true, "Sam"])
})

const problem = { people: [0, 1, 2].map(number => ({ number, contract: 960, most: 1440, nights: 2, rate: null, earliest: 0, latest: 20160 })), places, skills: [0, 1, 2].map(person => ({ person, skill: 0 })),
  away: [], offs: [], wishes: [], base: [], rest: 660, nightShift: 2, nightBonus: 2000, overtime: 5000, maxChanges: null }
const bytes = (value: unknown) => new TextEncoder().encode(JSON.stringify(value))

test("the solve service answers one request for each person and refuses a bad problem", async () => {
  const service = assignService(), first = service.solve("sam", bytes(problem)), second = await service.solve("sam", bytes(problem))
  expect(second).toEqual({ ok: false, status: "busy", code: 429 })
  const answer = await first
  if (!answer.ok) throw Error(answer.status)
  expect(answer.result.state).toBe("solved")
  expect(answer.result.options.every(option => option.standing === "proved" && option.phases.every(phase => phase.status === "Optimal"))).toBe(true)
  for (const bad of [{ ...problem, places: [] }, { ...problem, base: [{ person: 9, place: 0 }] }, { ...problem, extra: 1 }, { ...problem, rest: -1 }])
    expect(await service.solve("sam", bytes(bad))).toEqual({ ok: false, status: "invalid", code: 400 })
})
