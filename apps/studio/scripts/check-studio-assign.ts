import highs from "highs"
import { breaks, placeGroup, score, unplaced, type AssignCell, type AssignProblem, type AssignResult } from "../exact/assign-plan.ts"
import { previewSchedule } from "../exact/assign.ts"
import { previewRoster } from "../exact/roster.ts"
import { personMark } from "../exact/identity.ts"
import { scheduleView, type ScheduleBlockInput } from "../exact/schedule.ts"
import { readProblem } from "./assign-service.ts"
import { assignSolver } from "./assign-solver.ts"

const weeks = Number(process.argv[2] ?? 200), solve = assignSolver(await highs()), counts: Record<string, number> = {}
let seed = 12345
const pick = (below: number) => { seed = (seed * 1103515245 + 12345) & 0x7fffffff; return (seed >>> 8) % below }
const count = (name: string) => { counts[name] = (counts[name] ?? 0) + 1 }
const must = (holds: boolean, law: string, facts: unknown) => { if (!holds) throw Error(law + ": " + JSON.stringify(facts)) }
const refuses = (run: () => unknown) => { try { run() } catch { return true } return false }

function engineRules(p: AssignProblem, cells: readonly AssignCell[]) {
  const broken = new Set<string>(), sorted = [...cells].sort((a, b) => a.person - b.person || p.places[a.place]!.starts - p.places[b.place]!.starts)
  let last = 0, used = 0, nights = 0
  for (const cell of sorted) {
    const place = p.places[cell.place]!, person = p.people.find(item => item.number === cell.person)!
    if (!p.skills.some(item => item.person === cell.person && item.skill === place.skill)) broken.add("right_skill")
    if (p.away.some(item => item.person === cell.person && (item.day === place.day || (item.day === place.day + 1 && place.ends > item.day * 1440)))) broken.add("not_away")
    if (p.offs.some(item => item.person === cell.person && item.weekday === place.day && item.shift === place.shift)) broken.add("not_unavailable")
    last = (cell.person + 1) * 40000 + place.starts >= last + p.rest ? (cell.person + 1) * 40000 + place.ends : 9000000
    const hours = Math.max(used, cell.person * 100000) + place.ends - place.starts, late = Math.max(nights, cell.person * 1000) + (place.shift === p.nightShift ? 1 : 0)
    used = hours <= cell.person * 100000 + person.most ? hours : 9000000
    nights = late <= cell.person * 1000 + person.nights ? late : 900000
    if (place.starts < person.earliest || place.ends > person.latest) broken.add("rest_between_weeks")
  }
  if (last >= 9000000) broken.add("enough_rest")
  if (used >= 9000000) broken.add("weekly_hours")
  if (nights >= 900000) broken.add("night_limit")
  return [...broken].sort().join()
}

function smallWeek(): AssignProblem {
  const hours = [[360, 840], [840, 1320], [1320, 1800], [600, 1080]] as const
  const places = Array.from({ length: 5 + pick(3) }, () => {
    const day = [0, 1, 2, 5, 6][pick(5)]!, shift = pick(4), late = pick(3) ? 0 : 60 * (1 + pick(3))
    return { day, shift, starts: day * 1440 + hours[shift]![0] + late, ends: day * 1440 + hours[shift]![1] + (pick(2) ? late : 0), skill: pick(2) }
  })
  const people = [0, 1, 2, 3].map(number => ({ number, contract: 480 * (1 + pick(2)), most: 480 * (2 + pick(3)), nights: pick(3), rate: 1000 + pick(1999), earliest: pick(4) ? 0 : 400 + pick(1500), latest: pick(4) ? 20160 : 9500 + pick(1000) }))
  const skills = people.flatMap(person => [0, 1].filter(() => pick(5)).map(skill => ({ person: person.number, skill })))
  const base = pick(2) ? places.map((_, place) => ({ person: pick(4), place })).filter((cell, at, all) => all.findIndex(item => item.person === cell.person && placeGroup(places[item.place]!) === placeGroup(places[cell.place]!)) === at) : []
  return { people, places, skills, base, away: pick(2) ? [{ person: pick(4), day: pick(8) }] : [], offs: pick(2) ? [{ person: pick(4), weekday: pick(7), shift: pick(4) }] : [],
    wishes: Array.from({ length: pick(4) }, () => ({ person: pick(4), want: !pick(2), weekday: pick(2) ? pick(7) : null, shift: pick(4), strength: pick(101) })),
    rest: [480, 660, 720, 0, 960][pick(5)]!, nightShift: 2, weekend: [0, 1, 2, 3, 4, 5, 6].filter(() => !pick(3)), nightBonus: 2000 + pick(777), overtime: 5000, maxChanges: base.length && !pick(3) ? pick(4) : null }
}

const exactCost = (p: AssignProblem, cells: readonly AssignCell[]) => p.people.reduce((sum, person) => {
  const mine = cells.filter(cell => cell.person === person.number).map(cell => p.places[cell.place]!), minutes = (places: typeof mine) => places.reduce((total, place) => total + place.ends - place.starts, 0), worked = minutes(mine)
  return sum + person.rate! * (worked * 10000 + Math.max(0, worked - person.contract) * p.overtime + minutes(mine.filter(place => place.shift === p.nightShift)) * p.nightBonus) / 600000
}, 0)
const measures = (p: AssignProblem, cells: readonly AssignCell[]) => { const made = score(p, [...cells]); return { cost: exactCost(p, cells), overtime: made.overtime, changes: made.changes, burden: made.burden, wishes: made.missed } }

function checkWeek(p: AssignProblem) {
  const valid: AssignCell[][] = [], visit = (cells: AssignCell[]) => {
    if (cells.length < p.places.length) { for (const person of p.people) visit([...cells, { person: person.number, place: cells.length }]); return }
    const rules = engineRules(p, cells)
    must(rules === [...new Set(breaks(p, cells).map(item => item.rule))].sort().join(), "The screen names the rules the engine breaks", { p, cells })
    count("schedules")
    if (!rules) valid.push(cells)
  }
  visit([])
  const all = valid.map(cells => measures(p, cells)), inside = all.filter(item => p.maxChanges === null || item.changes <= p.maxChanges), result = solve(p)
  must(result.state === (inside.length ? "solved" : "impossible"), "Solved exactly when a schedule exists", { p, state: result.state })
  must(!result.timedOut, "A small week never says the time ran out", p)
  count(result.state)
  if (!inside.length) {
    must(result.irreducible && !(all.length && result.conflict.length), "Nothing fits is explained and proved", { p, result })
    for (const fix of result.fixes) if (fix.kind === "changes") must(fix.standing === "proved" && fix.amount === Math.min(...all.map(item => item.changes)) && !engineRules(p, fix.cells) && score(p, fix.cells).changes === fix.amount, "The fewest changes are the fewest", { p, fix })
      else if (fix.kind === "open") must(fix.open.length === fix.amount && !engineRules(p, fix.cells), "Leaving places open keeps every other rule", { p, fix })
    must(all.length ? result.fixes.some(fix => fix.kind === "changes") : result.fixes.length > 0, "A way out is offered", { p, fixes: result.fixes })
    return
  }
  checkUnplaced(p, result)
  for (const option of result.options) {
    let left = inside
    const made = measures(p, option.cells)
    must(option.standing === "proved" && !engineRules(p, option.cells), "Every option is proved and allowed", { p, option })
    for (const phase of option.phases) {
      const least = Math.min(...left.map(item => item[phase.aim]))
      must(Math.abs(made[phase.aim] - least) < 2e-3 && Math.abs(phase.bound - phase.value) < 2e-3, "Each aim reaches the best of every schedule", { p, option: option.id, phase, least })
      left = left.filter(item => item[phase.aim] <= least + 1e-4)
    }
  }
  for (const point of result.tradeoff) {
    must(exactCost(p, point.cells) <= Math.min(...inside.filter(item => item.changes <= point.changes).map(item => item.cost)) + 2e-3, "Each point is the cheapest for its changes", { p, point })
    must(!result.tradeoff.some(other => other !== point && other.changes <= point.changes && other.cost <= point.cost), "No point is worse than another", { p, point })
  }
}

function checkUnplaced(p: AssignProblem, result: AssignResult) {
  const ways = new Map([...result.options.map(item => [item.id as string, item.cells] as const), ...result.tradeoff.map(item => ["c" + item.changes, item.cells] as const)])
  for (const [, shown] of ways) {
    const told = unplaced(p, result, shown), without = p.people.filter(person => person.contract > 0 && !shown.some(cell => cell.person === person.number))
    must(told.map(item => item.person).join() === without.map(person => person.number).join(), "Everyone without a shift is named", { p, shown, told })
    for (const item of told) {
      const cells = ways.get(item.way), mine = cells?.filter(cell => cell.person === item.person) ?? []
      must(!!cells === [...ways.values()].some(other => other.some(cell => cell.person === item.person)) && (!cells || (mine.length > 0 && item.fits)), "Another schedule is named exactly when one places the person", { p, item })
      if (!cells) continue
      const costs = [exactCost(p, shown), exactCost(p, cells)] as const, paid = p.people.every(person => person.rate !== null)
      must(item.minutes === mine.reduce((sum, cell) => sum + p.places[cell.place]!.ends - p.places[cell.place]!.starts, 0) && item.changes === score(p, cells).changes && item.now === score(p, shown).changes, "The hours and changes are those of the named schedules", { p, item })
      must(paid ? item.saves !== null && Math.abs(item.saves - costs[0] + costs[1]) <= 1.01 : item.saves === null, "The cost is the difference of the two, and absent without pay", { p, item, costs })
      count("unplaced")
    }
  }
}

function checkUnpaid(p: AssignProblem) {
  const result = solve({ ...p, people: p.people.map(person => ({ ...person, rate: null })) })
  checkUnplaced(p, result)
  must(!result.tradeoff.length && result.options.every(option => option.score.cost === null && option.phases.every(phase => phase.aim !== "cost")), "Without pay no cost is made", { p })
}

function checkProblem(p: AssignProblem) {
  const read = (value: unknown) => readProblem(new TextEncoder().encode(JSON.stringify(value)))
  must(Bun.deepEquals(read(p), p), "A sound problem is read as sent", p)
  for (const bad of [{ ...p, places: [] }, { ...p, base: [{ person: 9, place: 0 }] }, { ...p, extra: 1 }, { ...p, rest: -1 }, { ...p, people: [...p.people, p.people[0]] }]) must(refuses(() => read(bad)), "An unsound problem is refused", bad)
}

const calendar = Array.from({ length: 70 }, (_, day) => new Date(Date.UTC(2026, 11, 21 - 7 * 7 + day)).toISOString().slice(0, 10))
const words = { open: "Open places", away: "Not available", cost: "Cost", changes: "Changes", plan: "Schedule", broken: "Breaks a rule", counts: "People on shift", purpose: "Cost a week" }
function checkScreen(p: AssignProblem) {
  const people = p.people.map(({ number, contract, most, nights }) => ({ id: "p" + number, face: "p" + number, number, name: "Person " + number, nameAr: "Person " + number, contract, most, nights })), held = p.places.map((_, place) => ({ person: pick(4), place })).filter(() => pick(3))
  const worked = !pick(3), ready = !!p.base.length, rides = p.places.filter(() => pick(5)).map(({ day, shift }) => ({ day, shift })), stage = pick(3) ? "open" : "sent", actor = pick(2) ? "user:a" : "user:b", out = pick(3) ? [] : ["1"]
  const week = (id: string, monday: string, firstDay: number, more = {}) => ({ id, monday, firstDay, revision: 1, stage: "published", places: p.places, rides: [], proposal: [], published: [], gaps: [], gapReason: "", returned: "", by: "user:a", at: "2026-12-22T10:00:00Z", worked: false, ...more })
  const book = { site: { id: "main", name: "Main", calendar, rest: p.rest, nightShift: 2, weekend: [...p.weekend], lateFrom: 1350, nightMore: 20, overtimeMore: 50, shifts: [0, 1, 2, 3].map(at => ({ en: "Shift " + at, ar: "Shift " + at, starts: 0, ends: 480 })), skillNames: [0, 1].map(at => ({ en: "Skill " + at, ar: "Skill " + at })), skills: p.skills, away: p.away.map(item => ({ person: item.person, day: item.day + 56 })), offs: p.offs },
    weeks: [week("w0", "2026-12-21", 49, { published: p.base }), week("w1", "2026-12-28", 56, { stage, rides, proposal: held, worked }), week("w2", "2027-01-04", 63)], people, wishes: p.wishes, pay: [], currency: "", seesPay: false, can: ["send", "publish", "giveBack"], actor, names: {} }
  const opened = book.weeks.filter(() => pick(2)), number = pick(10), roster = previewRoster(JSON.stringify({ ...book, weeks: opened }), { week: String(number), source: ["", "empty", "w0", "w1", "w2"][pick(5)]!, locale: "en" })
  must(roster.weeks.length === new Set(roster.weeks.map(item => item.id)).size && roster.weeks.every(item => !opened.some(week => week.firstDay === Number(item.id) * 7)) && roster.weeks.some(item => item.id === roster.week), "Only a week that isn’t open yet can be opened", { opened, roster })
  must(roster.source === "empty" ? roster.total === 0 : opened.some(week => week.id === roster.source), "Places come from an open week or from nowhere", { opened, roster })
  must(roster.lines.reduce((sum, line) => sum + line.counts.reduce((all, count) => all + Number(count), 0), 0) === roster.total, "The table of places counts every place once", roster)
  const gone = pick(2) ? "w0" : "w2", alone = { ...book, weeks: book.weeks.filter(item => item.id !== gone), can: ["openWeek"] }, waits = previewSchedule(JSON.stringify(alone), { week: "w1", chosen: "", drafts: [], answer: "", from: "", days: 7, words, locale: "en" })
  must(waits.besideWeek !== "" && previewRoster(JSON.stringify(alone), { week: waits.besideWeek, source: "", locale: "en" }).week === waits.besideWeek, "The missing week beside this one is the week offered to open", { alone, waits: waits.besideWeek })
  const own = { cells: stage === "open" ? held.map(cell => cell.person + "." + cell.place).join(" ") : "", past: [], out, most: pick(3) ? -1 : pick(9), reason: "Kept" }
  const shownIn = (week: string, drafts: readonly unknown[]) => previewSchedule(JSON.stringify(book), { week, chosen: "", drafts, answer: "", from: "", days: 7, words, locale: "en" })
  const plan = shownIn("w1", [{ ...own, week: "w1" }])
  must(JSON.stringify(shownIn("w1", [{ ...own, week: "w0" }, { ...own, week: "w2" }])) === JSON.stringify(shownIn("w1", [])), "What was changed in one week never shows in another", { book, own })
  const stranded = p.places.some(place => place.ends - place.day * 1440 > 1350 && !rides.some(ride => ride.day === place.day && ride.shift === place.shift)), facts = { book, plan }
  must(plan.shown.cost === "" && plan.current.cost === "" && !plan.paid && !plan.seesPay && !plan.model, "A person who can’t see pay sees no cost", facts)
  must(!plan.canSend || (stage === "open" && !stranded && !out.length), "Only an open week with transport and no trial can be sent", facts)
  must(!plan.canMake || (stage === "open" && !stranded && ready), "Only a week with transport and something to compare with can be made", facts)
  must(plan.canPublish === (stage === "sent" && actor !== "user:a" && !worked) && plan.needsOther === (stage === "sent" && !plan.canPublish), "Only someone who did not work on a sent week publishes it, and the others are told", facts)
  must(plan.schedule.days.every((day, at) => day.need === p.places.filter(place => place.day === at).length && day.have === held.filter(cell => p.places[cell.place]!.day === at).length), "The week counts every place once", facts)
  count("screens")
}

function checkGrid() {
  const day = (at: number) => "2026-12-" + (20 + at), clock = (hour: number) => String(hour).padStart(2, "0") + ":00", rows = ["a", "b", "c"].map(id => ({ id, label: id, detail: "", mark: personMark({ face: id, name: id }), limit: 480 }))
  const blocks = Array.from({ length: pick(9) }, (_, at): ScheduleBlockInput => { const on = pick(7), from = pick(24), hours = 1 + pick(12), end = from + hours; return { id: "s" + at, row: rows[pick(3)]!.id, start: day(on) + "T" + clock(from), end: day(on + (end > 23 ? 1 : 0)) + "T" + clock(end % 24), label: "s", tone: "blue", problem: "", change: pick(5) ? "" : "was", move: null } })
  const needs = [0, 1, 2, 3, 4, 5, 6].flatMap(on => ["Early", "Night"].filter(() => pick(3)).map(shift => ({ day: day(on), shift, have: pick(5), need: pick(5) })))
  const input = { rows, blocks, needs, closed: [], from: day(0), days: 7 as const, today: day(2), locale: "en", adds: false }, view = scheduleView(input)
  const length = (block: ScheduleBlockInput) => (Date.parse(block.end + "Z") - Date.parse(block.start + "Z")) / 60000
  for (const row of view.rows) {
    must(row.minutes === blocks.filter(block => block.row === row.id && block.change !== "was").reduce((sum, block) => sum + length(block), 0), "A row counts each present shift once", input)
    row.cells.forEach((cell, at) => {
      must(cell.blocks.map(block => block.id).sort().join() === blocks.filter(block => block.row === row.id && block.start.startsWith(day(at))).map(block => block.id).sort().join(), "A shift stands on the day it starts", input)
      must(new Set(cell.blocks.map(block => block.line)).size === cell.blocks.length, "Shifts in one cell never overlap", input)
    })
  }
  must(view.rows.every((row, at) => !at || row.y >= view.rows[at - 1]!.y + view.rows[at - 1]!.h), "Rows never overlap", input)
  view.days.forEach((shown, at) => { const mine = needs.filter(need => need.day === day(at)); must(shown.counted === !!mine.length && shown.short === mine.reduce((sum, need) => sum + Math.max(0, need.need - need.have), 0), "A gap in one shift is never hidden by another", input) })
  const block: ScheduleBlockInput = { id: "x", row: "a", start: day(1) + "T09:00", end: day(1) + "T17:00", label: "x", tone: "blue", problem: "", change: "", move: null }
  for (const bad of [{ blocks: [{ ...block, end: day(1) + "T08:00" }] }, { blocks: [{ ...block, row: "z" }] }, { blocks: [{ ...block, start: block.start + "Z" }] }, { blocks: [{ ...block, tone: "rose" }] }, { rows: [rows[0]!, rows[0]!] }]) must(refuses(() => scheduleView({ ...input, blocks: [], ...bad })), "Unusable input is refused", bad)
  count("grids")
}

for (let at = 0; at < weeks; at++) {
  const p = smallWeek()
  checkWeek(p)
  checkUnpaid(p)
  checkProblem(p)
  checkScreen(p)
  checkGrid()
}
console.log("assign: " + Object.entries(counts).map(([name, value]) => value + " " + name).join(", ") + "; every law held")
