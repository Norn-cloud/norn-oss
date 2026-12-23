import * as Schema from "effect/Schema"
import { breaks, inOrder, placeGroup, placeSeats, score, unplaced, type AssignBreak, type AssignCell, type AssignFix, type AssignGroup, type AssignProblem, type AssignResult, type AssignScore } from "./assign-plan.ts"
import type { AssignStep, GeneratedAssign } from "./assign-model.ts"
import { chartData, type ChartData } from "./chart.ts"
import { halted, localeText, Missing, openWork, refusalText, type OpenWork, type PlanBase } from "./decide.ts"
import { faceId, personMark } from "./identity.ts"
import { installedAction, preflightAction } from "./installed.ts"
import { apart, localInstant, localShortDate } from "./record-model.ts"
import { scheduleView, type ScheduleData } from "./schedule.ts"
import { decodeStrict } from "./studio-schema.ts"
import { currencyDigits, digest, isCurrency, money, samePerson, type CellRow, type WorkAdapter } from "./work-items.ts"
import { readRows, record, type Send } from "./work-session.ts"

const Whole = Schema.Int.check(Schema.isGreaterThanOrEqualTo(0)), Text = Schema.String
const Cell = Schema.Struct({ person: Whole, place: Whole })
const Place = Schema.Struct({ day: Whole, shift: Whole, starts: Whole, ends: Whole, skill: Whole })
const Named = Schema.Struct({ en: Text, ar: Text })
const readList = <S extends Schema.Decoder<unknown>>(item: S, value: unknown): readonly S["Type"][] => Schema.decodeUnknownSync(Schema.Array(item))(value)

const Ride = Schema.Struct({ day: Whole, shift: Whole })
const Book = Schema.Struct({
  site: Schema.Struct({ id: Text, name: Text, calendar: Schema.Array(Text), rest: Whole, nightShift: Whole, weekend: Schema.Array(Whole), lateFrom: Whole, nightMore: Whole, overtimeMore: Whole, shifts: Schema.Array(Schema.Struct({ en: Text, ar: Text, starts: Whole, ends: Whole })), skillNames: Schema.Array(Named),
    skills: Schema.Array(Schema.Struct({ person: Whole, skill: Whole })), away: Schema.Array(Schema.Struct({ person: Whole, day: Whole })), offs: Schema.Array(Schema.Struct({ person: Whole, weekday: Whole, shift: Whole })) }),
  weeks: Schema.Array(Schema.Struct({ id: Text, monday: Text, firstDay: Whole, revision: Whole, stage: Text, places: Schema.Array(Place), rides: Schema.Array(Ride), proposal: Schema.Array(Cell), published: Schema.Array(Cell), gaps: Schema.Array(Whole),
    gapReason: Text, returned: Text, by: Text, at: Text, worked: Schema.Boolean })),
  people: Schema.Array(Schema.Struct({ id: Text, face: Text, number: Whole, name: Text, nameAr: Text, contract: Whole, most: Whole, nights: Whole })),
  wishes: Schema.Array(Schema.Struct({ person: Whole, want: Schema.Boolean, weekday: Schema.NullOr(Whole), shift: Schema.NullOr(Whole), strength: Whole })),
  pay: Schema.Array(Schema.Struct({ id: Text, version: Whole, number: Whole })), currency: Text, seesPay: Schema.Boolean,
  can: Schema.Array(Schema.Literals(["send", "publish", "giveBack", "openWeek"])), actor: Text, names: Schema.Record(Text, Text),
})
type Book = typeof Book.Type
export type Week = Book["weeks"][number]
const Start = Schema.Struct({ site: Schema.NullOr(Book.fields.site), weeks: Book.fields.weeks, can: Book.fields.can })
export type Start = typeof Start.Type

class NotReady extends Missing {
  constructor(reason: string, readonly start: Start) { super(reason) }
}

const Draft = Schema.Struct({
  week: Text.check(Schema.isMaxLength(200)), cells: Text.check(Schema.isMaxLength(4000)), past: Schema.Array(Text.check(Schema.isMaxLength(4000))).check(Schema.isMaxLength(400)),
  out: Schema.Array(Text.check(Schema.isMaxLength(4))).check(Schema.isMaxLength(40)), most: Schema.Int.check(Schema.isBetween({ minimum: -1, maximum: 96 })), reason: Text.check(Schema.isMaxLength(300)),
})
const AskSchema = Schema.Struct({
  week: Text.check(Schema.isMaxLength(200)), chosen: Text.check(Schema.isMaxLength(20)), drafts: Schema.Array(Draft).check(Schema.isMaxLength(40)),
  answer: Text.check(Schema.isMaxLength(900000)),
  from: Text.check(Schema.isMaxLength(10)), days: Schema.Literals([1, 7, 14]),
  words: Schema.Struct({ open: Text, away: Text, cost: Text, changes: Text, plan: Text, broken: Text, counts: Text, purpose: Text }), locale: localeText,
})
type Asked = typeof AskSchema.Type
type Ask = Asked & typeof Draft.Type
const inWeek = (asked: Asked, week: string): Ask => ({ ...asked, ...(asked.drafts.find(item => item.week === week) ?? { week, cells: "", past: [], out: [], most: -1, reason: "" }) })

export type ScheduleOption = { id: string; standing: string; gap: string; cost: string; costMore: string; costLess: string; changes: number; refused: number; wishes: number; burden: number; overtime: string; open: number; chosen: boolean; edited: boolean }
export type SchedulePhase = { option: string; aim: string; status: string; figures: { id: string; text: string }[] }
export type ScheduleRule = { key: string; rule: string; name: string; day: string; shift: string; skill: string; otherDay: string; otherShift: string; hours: string; limit: string; busy: boolean; count: number }
export type ScheduleFix = { kind: string; amount: number; proved: boolean; usable: boolean; cells: string; where: ScheduleRule[] }
export type ScheduleUnplaced = { id: string; name: string; person: string; fits: boolean; way: string; changes: number; now: number; hours: string; contract: string; less: string; more: string }
export type SchedulePlan = {
  state: "ready" | "missing"; week: string; weeks: { id: string; label: string }[]; dates: { day: string; week: string }[]; stage: string; by: string; when: string; returned: string; gapReason: string
  title: string; people: number; places: number; schedule: ScheduleData; current: ScheduleOption; shown: ScheduleOption; options: ScheduleOption[]
  outcome: string; proved: boolean; phases: SchedulePhase[]; variables: number; integers: number; rows: number; entries: number; families: { rule: string; rows: number }[]; seconds: string; solves: number; engine: string; method: string; model: string
  conflict: ScheduleRule[]; irreducible: boolean; fixes: ScheduleFix[]; tradeoff: ChartData; problems: ScheduleRule[]
  crew: { id: string; name: string; out: boolean }[]; most: number; reach: number; counts: number[]; rest: string; noRide: string; noBase: boolean; nowBroken: number; timedOut: boolean; nightMore: number; overMore: number; weekend: string
  canMake: boolean; canEdit: boolean; canSend: boolean; canPublish: boolean; canReturn: boolean; needsOther: boolean; unplaced: ScheduleUnplaced[]; seesPay: boolean; paid: boolean; planable: boolean; canOpen: boolean; besideOpen: string; besideWeek: string
}
export type ScheduleResult = { status: string; answer: string; cells: string; block: string; receipt: string; code: string; message: string; step: string; rule: ScheduleRule; attempt: string }
export type Answered = Partial<ScheduleResult> & { status: string }

const weekMinutes = 10080
export const lastWeek = 56
const openRow = "@open"
export const noRule = (): ScheduleRule => ({ key: "", rule: "", name: "", day: "", shift: "", skill: "", otherDay: "", otherShift: "", hours: "", limit: "", busy: false, count: 0 })

const wholeOf = (row: CellRow, key: string) => {
  const value = row.values[key]
  if (!Number.isSafeInteger(value) || Number(value) < 0) throw Error("Invalid schedule number")
  return Number(value)
}
const textOf = (row: CellRow, key: string) => {
  const value = row.values[key] ?? ""
  if (typeof value !== "string") throw Error("Invalid schedule text")
  return value
}
const maybe = (value: unknown) => value === undefined || value === null ? null : Number.isSafeInteger(value) && Number(value) >= 0 ? Number(value) : (() => { throw Error("Invalid schedule number") })()

function planOf(open: OpenWork, page: string) {
  const plan = open.active.schedules.find(item => item.id === page)
  if (!plan) throw Error("Schedule unavailable")
  return plan
}

async function bookOf(open: OpenWork, page: string): Promise<{ plan: GeneratedAssign; book: Book }> {
  const { active, send, get } = open, plan = planOf(open, page), scope = active.org + "/" + active.env
  const [sites, weeks, people, wishes, pay] = await Promise.all([plan.site, plan.week, plan.person, plan.wish, plan.pay].map(object => readRows(get, scope, object)))
  if ([sites, weeks, people, wishes].some(read => read!.incomplete)) throw new Missing("hidden")
  const site = sites!.rows[0]
  if (!site || sites!.rows.length !== 1) throw new Missing("site")
  const currency = pay!.rows[0]?.values.currency
  const ids = [...new Set(weeks!.rows.flatMap(row => [textOf(row, "sent_by"), textOf(row, "published_by")]))].filter(id => /^user:[^\s]{1,250}$/.test(id)).sort().slice(0, 40)
  const names = ids.length ? await send("/api/work/people?" + ids.map(id => "id=" + encodeURIComponent(id)).join("&"), { cache: "no-store", credentials: "same-origin", redirect: "error",
    headers: { "x-norn-session": active.session, "x-norn-revision": active.revision } }).then(async response => {
    const value: unknown = response.ok ? await response.json() : null
    return record(value) && record(value.names) ? Object.fromEntries(Object.entries(value.names).filter((entry): entry is [string, string] => typeof entry[1] === "string")) : {}
  }).catch(() => ({})) : {}
  const skillNames = readList(Named, site.values.skill_names)
  const book: Book = {
    site: { id: site.id, name: textOf(site, "name"), calendar: readList(Text, site.values.calendar), rest: wholeOf(site, "rest"), nightShift: wholeOf(site, "night_shift"), weekend: readList(Whole, site.values.weekend), lateFrom: wholeOf(site, "late_from"), nightMore: wholeOf(site, "night_more"), overtimeMore: wholeOf(site, "overtime_more"), shifts: readList(Schema.Struct({ en: Text, ar: Text, starts: Whole, ends: Whole }), site.values.shifts), skillNames,
      skills: readList(Schema.Struct({ person: Whole, skill: Whole }), site.values.skills), away: readList(Schema.Struct({ person: Whole, day: Whole }), site.values.away), offs: readList(Schema.Struct({ person: Whole, weekday: Whole, shift: Whole }), site.values.offs) },
    weeks: weeks!.rows.map(row => ({ id: row.id, monday: textOf(row, "monday"), firstDay: wholeOf(row, "first_day"), revision: wholeOf(row, "revision"), stage: textOf(row, "stage"), places: readList(Place, row.values.places), rides: readList(Ride, row.values.rides),
      proposal: readList(Cell, row.values.proposal), published: readList(Cell, row.values.published), gaps: readList(Whole, row.values.gaps), gapReason: textOf(row, "gap_reason"), returned: textOf(row, "return_reason"), by: textOf(row, textOf(row, "stage") === "published" ? "published_by" : "sent_by"), at: textOf(row, textOf(row, "stage") === "published" ? "published_at" : "sent_at"), worked: plan.workers.some(key => samePerson(row.values[key], active.actor)) }))
      .sort((a, b) => a.firstDay - b.firstDay),
    people: people!.rows.map(row => ({ id: row.id, face: faceId(plan.faces, row.values, row.id), number: wholeOf(row, "number"), name: textOf(row, "name"), nameAr: textOf(row, "name_ar"), contract: wholeOf(row, "contract"), most: wholeOf(row, "most"), nights: wholeOf(row, "nights") })).sort((a, b) => a.number - b.number),
    wishes: wishes!.rows.filter(row => row.values.state === "confirmed").map(row => ({ person: wholeOf(row, "number"), want: row.values.wish === "want", weekday: maybe(row.values.weekday), shift: maybe(row.values.shift), strength: wholeOf(row, "strength") }))
      .sort((a, b) => a.person - b.person || Number(a.want) - Number(b.want) || (a.weekday ?? 9) - (b.weekday ?? 9) || (a.shift ?? 9) - (b.shift ?? 9)),
    pay: pay!.rows.map(row => ({ id: row.id, version: row.version, number: wholeOf(row, "number") })).sort((a, b) => a.number - b.number), currency: isCurrency(currency) ? currency : "",
    seesPay: plan.seesPay && active.versionedReveal && isCurrency(currency) && !pay!.incomplete && pay!.rows.every(row => row.values.currency === currency), can: plan.can, actor: active.actor, names,
  }
  if (!book.people.length) throw new NotReady("people", book)
  if (!book.weeks.length) throw new NotReady("weeks", book)
  return { plan, book }
}

export async function assignBase(open: OpenWork, page: string): Promise<PlanBase> {
  try {
    return { state: "ready", reason: "", facts: JSON.stringify((await bookOf(open, page)).book) }
  } catch (error) {
    if (!(error instanceof NotReady)) throw error
    const { site, weeks, can } = error.start
    return { state: "missing", reason: error.message, facts: error.message === "weeks" && can.includes("openWeek") ? JSON.stringify({ site, weeks, can }) : "" }
  }
}

export function readStart(text: string): Start {
  const { site, weeks, can } = JSON.parse(text) as Record<string, unknown>
  return decodeStrict(Start, { site, weeks, can })
}

export async function startNow(open: OpenWork, page: string): Promise<{ plan: GeneratedAssign; start: Start }> {
  const plan = planOf(open, page)
  try {
    return { plan, start: (await bookOf(open, page)).book }
  } catch (error) {
    if (error instanceof NotReady) return { plan, start: error.start }
    throw error
  }
}
const readBook = (text: string): Book => decodeStrict(Book, JSON.parse(text))

const neighbours = (book: Book, week: Week) => ({ before: book.weeks.find(item => item.firstDay === week.firstDay - 7), after: book.weeks.find(item => item.firstDay === week.firstDay + 7) })
const pick = (book: Book, id: string) => book.weeks.find(item => item.id === id) ?? book.weeks.find(item => item.stage !== "published" && neighbours(book, item).before && neighbours(book, item).after) ??
  book.weeks.findLast(item => neighbours(book, item).before && neighbours(book, item).after) ?? book.weeks[0]!

const rates = new Map<string, { until: number; byPerson: ReadonlyMap<number, number> }>()
function ratesFor(token: string) {
  const held = rates.get(token)
  if (held && held.until < Date.now()) rates.delete(token)
  return held && held.until >= Date.now() ? held.byPerson : null
}

async function openPay(open: OpenWork, plan: GeneratedAssign, book: Book, purpose: string) {
  const token = await digest([open.active.pin, book.pay])
  if (ratesFor(token)) return token
  const byPerson = new Map<number, number>()
  for (const row of book.pay) {
    const response = await open.request("/v1/objects/" + encodeURIComponent(plan.pay) + "/" + encodeURIComponent(row.id) + "/reveal", { method: "POST", headers: { "content-type": "application/json", "if-match": `"${row.version}"` },
      body: JSON.stringify({ property: "hourly_minor", expectedVersion: row.version, purpose, idempotencyKey: crypto.randomUUID() }) })
    if (response.status === 412) throw new Missing("moved")
    const value: unknown = response.ok ? await response.json() : null
    if (!record(value) || !record(value.receipt) || value.receipt.id !== row.id || value.receipt.property !== "hourly_minor" || !Number.isSafeInteger(value.value) || Number(value.value) < 1) throw Error("Unconfirmed disclosure")
    byPerson.set(row.number, Number(value.value))
  }
  rates.clear()
  rates.set(token, { until: Date.now() + 900000, byPerson })
  return token
}

export function problemOf(book: Book, week: Week, out: readonly string[], most: number, pay: ReadonlyMap<number, number> | null): AssignProblem {
  const { before, after } = neighbours(book, week), { site } = book
  const earliest = (person: number) => Math.max(0, ...(before?.published ?? []).filter(cell => cell.person === person).map(cell => before!.places[cell.place]!.ends + site.rest - weekMinutes))
  const latest = (person: number) => Math.min(20160, ...(after?.published ?? []).filter(cell => cell.person === person).map(cell => after!.places[cell.place]!.starts + weekMinutes - site.rest))
  const paid = pay && book.people.every(person => pay.has(person.number)) ? pay : null
  const absent = book.people.filter(person => out.includes(String(person.number))).flatMap(person => [0, 1, 2, 3, 4, 5, 6, 7].map(day => ({ person: person.number, day })))
  const seats = placeSeats(week.places), held = before ? placeSeats(before.places) : []
  const last = before?.published.flatMap(cell => { const at = seats.indexOf(held[cell.place]!); return at < 0 ? [] : [{ person: cell.person, place: at }] }) ?? []
  return { people: book.people.map(({ number, contract, most, nights }) => ({ number, contract, most, nights, rate: paid?.get(number) ?? null, earliest: earliest(number), latest: latest(number) })),
    places: [...week.places], skills: [...site.skills], offs: [...site.offs], wishes: [...book.wishes],
    away: [...site.away.map(item => ({ person: item.person, day: item.day - week.firstDay })).filter(item => item.day >= 0 && item.day <= 7 && !out.includes(String(item.person))), ...absent],
    base: week.published.length ? [...week.published] : last, rest: site.rest, nightShift: site.nightShift, weekend: [...site.weekend], nightBonus: site.nightMore * 100, overtime: site.overtimeMore * 100, maxChanges: most < 0 ? null : most }
}

const stranded = (book: Book, week: Week) => week.places.findIndex(place => place.ends - place.day * 1440 > book.site.lateFrom && !week.rides.some(ride => ride.day === place.day && ride.shift === place.shift))

const Answer = Schema.Struct({ week: Text, revision: Whole, places: Whole, token: Text, result: Text })
type Kept = { token: string; result: AssignResult | null }
function readAnswer(text: string, week: Week): Kept {
  if (!text) return { token: "", result: null }
  const answer = decodeStrict(Answer, JSON.parse(text))
  if (answer.week !== week.id) return { token: answer.token, result: null }
  return { token: answer.token, result: answer.result && answer.revision === week.revision && answer.places === week.places.length ? JSON.parse(answer.result) as AssignResult : null }
}

const packCells = (cells: readonly AssignCell[]) => cells.map(cell => cell.person + "." + cell.place).join(" ")
function unpackCells(text: string, p: AssignProblem): AssignCell[] {
  if (text === "-") return []
  return text.split(" ").map(part => {
    const match = /^(\d{1,2})\.(\d{1,2})$/.exec(part)
    if (!match || !p.people.some(person => person.number === Number(match[1])) || !p.places[Number(match[2])]) throw Error("Invalid schedule")
    return { person: Number(match[1]), place: Number(match[2]) }
  })
}
const keepCells = (cells: readonly AssignCell[]) => packCells(cells) || "-"

function shownCells(ask: Ask, week: Week, p: AssignProblem, result: AssignResult | null) {
  if (week.stage === "sent") return [...week.proposal]
  if (ask.cells) return unpackCells(ask.cells, p)
  const point = /^c(\d{1,2})$/.exec(ask.chosen)
  const made = point ? result?.tradeoff.find(item => item.changes === Number(point[1]))?.cells : result?.options.find(item => item.id === ask.chosen)?.cells
  return made ?? [...(week.published.length || week.stage === "published" ? week.published : week.proposal)]
}

export const arabic = (locale: string) => /^ar(-|$)/i.test(locale)
const hoursText = (minutes: number) => String(Math.round(minutes / 6) / 10)
export const clock = (minute: number) => String(Math.floor(minute % 1440 / 60)).padStart(2, "0") + ":" + String(minute % 60).padStart(2, "0")

function speaker(book: Book, week: Week, locale: string) {
  const long = new Intl.DateTimeFormat(locale, { weekday: "long", timeZone: "UTC" }), date = (day: number) => new Date(Date.parse(week.monday + "T00:00:00Z") + day * 86400000)
  const word = (item: { en: string; ar: string } | undefined) => item ? arabic(locale) ? item.ar : item.en : ""
  const person = (number: number) => { const found = book.people.find(item => item.number === number); return found ? arabic(locale) ? found.nameAr : found.name : "" }
  return { person, day: (day: number) => day < 0 ? "" : long.format(date(day)), shift: (shift: number) => word(book.site.shifts[shift]), skill: (skill: number) => word(book.site.skillNames[skill]),
    wall: (minute: number) => date(Math.floor(minute / 1440)).toISOString().slice(0, 10) + "T" + clock(minute), iso: (day: number) => date(day).toISOString().slice(0, 10) }
}
type Speaker = ReturnType<typeof speaker>
export const weekDays = [0, 1, 2, 3, 4, 5, 6]
export const dateAfter = (monday: string, days: number) => new Date(Date.parse(monday + "T00:00:00Z") + days * 86400000).toISOString().slice(0, 10)

function sayBreak(item: AssignBreak, p: AssignProblem, say: Speaker): ScheduleRule {
  const place = p.places[item.place], other = item.other < 0 ? undefined : p.places[item.other], hours = item.rule === "enough_rest" || item.rule === "weekly_hours"
  return { key: [item.rule, item.person, item.place].join(":"), rule: item.rule, name: say.person(item.person), day: place ? say.day(place.day) : "", shift: place ? say.shift(place.shift) : "", skill: place ? say.skill(place.skill) : "",
    otherDay: other ? say.day(other.day) : "", otherShift: other ? say.shift(other.shift) : "", hours: hours ? hoursText(Math.max(0, item.is)) : String(item.is), limit: hours ? hoursText(item.limit) : String(item.limit), busy: item.rule === "enough_rest" && item.is < 0, count: 1 }
}

function sayGroup(group: AssignGroup, p: AssignProblem, say: Speaker): ScheduleRule {
  const person = p.people.find(item => item.number === group.person)
  return { ...noRule(), key: [group.rule, group.person, group.day, group.shift, group.skill].join(":"), rule: group.rule, name: say.person(group.person), day: say.day(group.day), shift: say.shift(group.shift), skill: say.skill(group.skill),
    limit: group.rule === "weekly_hours" ? hoursText(person?.most ?? 0) : group.rule === "night_limit" ? String(person?.nights ?? 0) : group.rule === "enough_rest" ? hoursText(p.rest) : "",
    count: group.rule === "cover" ? p.places.filter(place => place.day === group.day && place.shift === group.shift && place.skill === group.skill).length : 1 }
}

const blankOption = (): ScheduleOption => ({ id: "", standing: "", gap: "", cost: "", costMore: "", costLess: "", changes: 0, refused: 0, wishes: 0, burden: 0, overtime: "0", open: 0, chosen: false, edited: false })
export const blankSchedule = (): SchedulePlan => ({ state: "missing", week: "", weeks: [], dates: [], stage: "", by: "", when: "", returned: "", gapReason: "", title: "", people: 0, places: 0,
  schedule: scheduleView({ rows: [], blocks: [], needs: [], closed: [], from: "2026-01-01", days: 7, today: "2026-01-01", locale: "en", adds: false }),
  current: blankOption(), shown: blankOption(), options: [], outcome: "", proved: false, phases: [], variables: 0, integers: 0, rows: 0, entries: 0, families: [], seconds: "", solves: 0, engine: "", method: "", model: "", conflict: [], irreducible: false, fixes: [],
  tradeoff: chartData({ kind: "scatter", series: [], axes: [{ label: "", format: { style: "number" } }, { label: "", format: { style: "number" } }], points: [] }), problems: [], crew: [], most: -1, reach: 0, counts: [], rest: "", noRide: "", noBase: false, nowBroken: 0, timedOut: false, nightMore: 0, overMore: 0, weekend: "",
  canMake: false, canEdit: false, canSend: false, canPublish: false, canReturn: false, needsOther: false, unplaced: [], seesPay: false, paid: false, planable: false, canOpen: false, besideOpen: "", besideWeek: "" })

const percent = (gap: number) => gap === 0 ? "0%" : gap < 0.0001 ? "<0.01%" : (gap * 100).toFixed(2) + "%"
const shiftTones = ["sky", "violet", "slate", "plum"] as const

function drawSchedule(book: Book, week: Week, p: AssignProblem, cells: readonly AssignCell[], found: readonly AssignBreak[], ask: Ask, say: Speaker, edit: boolean) {
  const held = new Map(cells.map(cell => [cell.place, cell.person])), known = new Set(p.base.map(cell => cell.person + ":" + placeGroup(p.places[cell.place]!)))
  const grown = p.base.length ? Math.max(...p.base.map(cell => cell.place)) + 1 : p.places.length
  const isRow = (person: number) => String(person)
  const bad = new Set(found.map(item => item.place)), rows = book.people.map(person => ({ id: isRow(person.number), label: say.person(person.number),
    detail: book.site.skills.filter(item => item.person === person.number).map(item => say.skill(item.skill)).join(arabic(ask.locale) ? "، " : ", "), mark: personMark({ face: person.face, name: say.person(person.number) }), limit: ask.days === 1 ? null : person.most * ask.days / 7 }))
  const shifts = book.site.shifts.map((_, at) => at)
  const next = ask.days === 14 ? neighbours(book, week).after : undefined, later = new Map(next?.published.map(cell => [cell.place, cell.person]))
  const first = ask.days === 1 && weekDays.some(day => say.iso(day) === ask.from) ? ask.from : week.monday
  const cover = (from: number, places: Week["places"], taken: ReadonlyMap<number, number>) => weekDays.flatMap(day => [undefined, ...shifts].map(shift => {
    const wanted = places.flatMap((place, at) => place.day === day && (shift === undefined || place.shift === shift) ? [at] : [])
    return { day: say.iso(from + day), have: wanted.filter(at => taken.has(at)).length, need: wanted.length, ...shift === undefined ? {} : { shift: say.shift(shift) } }
  }))
  const shut = (from: number) => book.people.flatMap(person => weekDays.filter(day => (from ? book.site.away.some(item => item.person === person.number && item.day === week.firstDay + from + day) : p.away.some(item => item.person === person.number && item.day === day)) ||
    shifts.every(shift => p.offs.some(item => item.person === person.number && item.weekday === day && item.shift === shift))).map(day => ({ row: isRow(person.number), day: say.iso(from + day), label: ask.words.away })))
  return scheduleView({
    rows: [{ id: openRow, label: ask.words.open, detail: "", mark: { initials: "", icon: "people", face: "" }, limit: null }, ...rows],
    blocks: [...p.places.map((place, at) => {
      const person = held.get(at)
      return { id: "p" + at, row: person === undefined ? openRow : isRow(person), start: say.wall(place.starts), end: say.wall(place.ends), label: say.shift(place.shift) + " · " + say.skill(place.skill), tone: shiftTones[place.shift] ?? "neutral",
        problem: bad.has(at) && person !== undefined ? ask.words.broken : "", change: at >= grown ? "new" as const : person !== undefined && !known.has(person + ":" + placeGroup(place)) ? "moved" as const : "" as const,
        move: edit ? { step: "move", available: true, reason: "" } : null }
    }), ...(next?.places ?? []).map((place, at) => ({ id: "n" + at, row: later.has(at) ? isRow(later.get(at)!) : openRow, start: say.wall(place.starts + weekMinutes), end: say.wall(place.ends + weekMinutes), label: say.shift(place.shift) + " · " + say.skill(place.skill),
      tone: shiftTones[place.shift] ?? "neutral", problem: "", change: "" as const, move: null }))],
    needs: [...cover(0, p.places, held), ...next ? cover(7, next.places, later) : []], closed: [...shut(0), ...next ? shut(7) : []],
    from: first, days: ask.days, today: new Date().toISOString().slice(0, 10), locale: ask.locale, adds: false, counts: ask.words.counts,
  })
}

export function previewSchedule(text: string, raw: unknown): SchedulePlan {
  const asked = decodeStrict(AskSchema, raw)
  if (!text) return blankSchedule()
  const book = readBook(text), week = pick(book, asked.week), ask = inWeek(asked, week.id), { token, result } = readAnswer(ask.answer, week), pay = ratesFor(token), p = problemOf(book, week, ask.out, ask.most, pay), say = speaker(book, week, ask.locale)
  const { before, after } = neighbours(book, week), planable = !!before && !!after, beside = week.firstDay + (before ? 7 : -7)
  const cash = (minor: number) => apart(money(minor, book.currency || "USD"), ask.locale), cells = shownCells(ask, week, p, result), base = score(p, p.base), found = breaks(p, cells, week.stage === "sent" ? week.gaps : p.places.map((_, at) => at).filter(at => !cells.some(cell => cell.place === at)))
  const own = (id: string, standing: string, gap: number | null, made: AssignScore, chosen: boolean, edited = false): ScheduleOption => {
    const more = made.cost === null || base.cost === null ? 0 : made.cost - base.cost
    return { id, standing, gap: gap === null ? "" : percent(gap), cost: made.cost === null ? "" : cash(made.cost), costMore: more > 0 ? cash(more) : "", costLess: more < 0 ? cash(-more) : "", changes: made.changes, refused: made.refused, wishes: made.wishes, burden: made.burden,
      overtime: hoursText(made.overtime), open: made.open, chosen, edited }
  }
  const point = /^c(\d{1,2})$/.exec(ask.chosen), at = point ? result?.tradeoff.find(item => item.changes === Number(point[1])) : undefined
  const named = result?.options.find(item => item.id === ask.chosen), edited = ask.cells !== "" && week.stage !== "sent"
  const amount = (aim: string, value: number) => !Number.isFinite(value) ? "—" : aim === "cost" ? cash(Math.round(value)) : aim === "overtime" ? hoursText(value) : String(Math.round(value * 1000) / 1000)
  const waiting = week.stage === "sent", mine = week.worked || week.by === book.actor, can = (step: AssignStep) => book.can.includes(step), edit = can("send") && !waiting && planable
  const usable = (fix: AssignFix) => (fix.kind === "open" || fix.kind === "changes") && !fix.where.length
  const noBase = week.stage === "open" && !p.base.length, open = p.places.map((_, at) => at).filter(at => !p.base.some(cell => cell.place === at))
  const late = week.stage === "open" ? week.places[stranded(book, week)] : undefined
  const compared = result && (named || at) && !edited && !waiting ? unplaced(p, result, cells) : []
  const scale = 10 ** currencyDigits(book.currency || "USD")
  return {
    state: "ready", week: week.id, weeks: book.weeks.map(item => ({ id: item.id, label: localShortDate(item.monday, ask.locale) })), dates: book.weeks.flatMap(item => weekDays.map(day => ({ day: dateAfter(item.monday, day), week: item.id }))), stage: week.stage, by: book.names[week.by] ?? "", when: week.at ? localInstant(week.at, ask.locale) : "", returned: week.stage === "open" ? week.returned : "", gapReason: waiting ? week.gapReason : "",
    title: localShortDate(week.monday, ask.locale) + " – " + localShortDate(say.iso(6), ask.locale), people: book.people.length, places: week.places.length, schedule: drawSchedule(book, week, p, cells, found, ask, say, edit),
    current: own(week.published.length ? "now" : "last", "", 0, base, !named && !at && !edited), shown: own(edited ? "own" : at ? ask.chosen : named?.id ?? "now", edited ? "" : at?.standing ?? (named ? standingOf(named) : ""), at ? null : named?.gap ?? null, score(p, cells), true, edited),
    options: (result?.options ?? []).map(item => own(item.id, standingOf(item), item.gap, score(p, item.cells), item === named && !edited)), outcome: result?.state ?? "", proved: !!result?.options.length && result.options.every(item => item.standing === "proved"),
    phases: (result?.options ?? []).flatMap(item => item.phases.map(phase => ({ option: item.id, aim: phase.aim, status: phase.status, figures: [{ id: "value", text: amount(phase.aim, phase.value) }, { id: "bound", text: amount(phase.aim, phase.bound) }, { id: "gap", text: percent(phase.gap) }, { id: "nodes", text: String(Math.max(0, phase.nodes)) }, { id: "seconds", text: phase.seconds.toFixed(2) }] }))),
    variables: result?.size.variables ?? 0, integers: result?.size.integers ?? 0, rows: result?.size.rows ?? 0, entries: result?.size.entries ?? 0, families: result?.size.families ?? [], seconds: result ? result.seconds.toFixed(1) : "", solves: result?.solves ?? 0,
    engine: result?.engine ?? "", method: result?.method ?? "", model: pay || !book.seesPay ? result?.model ?? "" : "",
    conflict: (result?.conflict ?? []).map(item => sayGroup(item, p, say)), irreducible: result?.irreducible ?? false,
    fixes: (result?.fixes ?? []).map(fix => ({ kind: fix.kind, amount: fix.amount, proved: fix.standing === "proved", usable: usable(fix), cells: keepCells(fix.cells),
      where: fix.kind === "open" ? fix.open.map(place => sayBreak({ rule: "every_place_counted", person: -1, place, other: -1, is: 0, limit: 0 }, p, say)) : fix.where.map(item => sayBreak(item, p, say)) })),
    tradeoff: chartData({ kind: "scatter", series: [{ id: "plan", label: ask.words.plan, tone: "indigo" }], axes: [{ label: ask.words.changes, format: { style: "number" }, whole: true }, { label: ask.words.cost, format: { style: "currency", currency: book.currency || "USD", digits: 0 } }],
      points: (result?.tradeoff ?? []).map(item => ({ id: "c" + item.changes, label: ask.words.plan, series: "plan", at: [item.changes, item.cost / scale] as const, shown: [String(item.changes), cash(item.cost)] as const, picked: item === at || (!edited && named?.score.changes === item.changes && named.score.cost === item.cost) })) }),
    unplaced: compared.map(item => ({ id: String(item.person), name: say.person(item.person), person: say.person(item.person).split(" ")[0]!, fits: item.fits, way: item.way, changes: item.changes, now: item.now, hours: hoursText(item.minutes), contract: hoursText(item.contract),
      less: item.saves !== null && item.saves > 0 ? cash(item.saves) : "", more: item.saves !== null && item.saves < 0 ? cash(-item.saves) : "" })),
    problems: found.filter(item => item.rule !== "every_place_counted").map(item => sayBreak(item, p, say)), crew: book.people.map(person => ({ id: String(person.number), name: say.person(person.number), out: ask.out.includes(String(person.number)) })),
    most: ask.most, reach: week.places.length, counts: Array.from({ length: week.places.length + 1 }, (_, i) => i), rest: hoursText(p.rest), noRide: late ? say.day(late.day) + ", " + say.shift(late.shift) : "", nightMore: book.site.nightMore, overMore: book.site.overtimeMore, weekend: new Intl.ListFormat(ask.locale).format([...book.site.weekend].sort().map(say.day)), noBase, nowBroken: breaks(problemOf(book, week, [], -1, null), p.base, open).filter(item => item.rule !== "every_place_counted").length, timedOut: result?.timedOut ?? false,
    canMake: edit && !late && !noBase, canEdit: edit, canSend: edit && !late && cells.length > 0 && (named !== undefined || at !== undefined || edited) && ask.out.length === 0, canPublish: can("publish") && waiting && !mine, canReturn: can("giveBack") && waiting,
    needsOther: can("publish") && waiting && mine, seesPay: book.seesPay, paid: base.cost !== null, planable, canOpen: can("openWeek"), besideOpen: planable || week.stage === "published" ? "" : localShortDate(dateAfter(week.monday, before ? 7 : -7), ask.locale),
    besideWeek: planable || week.stage === "published" || !can("openWeek") || book.site.calendar[beside] === undefined || beside > lastWeek * 7 ? "" : String(beside / 7),
  }
}

const standingOf = (item: AssignResult["options"][number]) => item.standing === "found" && item.phases[0]!.status === "Optimal" ? "first" : item.standing
const sameFacts = (book: Book, text: string) => JSON.stringify({ ...book, names: {} }) === JSON.stringify({ ...readBook(text), names: {} })

async function solveSchedule(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, facts: string, asked: Asked, payOnly: boolean): Promise<Answered> {
  try {
    const open = await openWork(send, adapters, pin, asked.locale), { plan, book } = await bookOf(open, page)
    if (!sameFacts(book, facts)) return { status: "stale", answer: "" }
    const week = pick(book, asked.week), ask = inWeek(asked, week.id), token = book.seesPay ? await openPay(open, plan, book, ask.words.purpose) : ""
    const answer = (result: string) => JSON.stringify({ week: week.id, revision: week.revision, places: week.places.length, token, result } satisfies typeof Answer.Type)
    if (payOnly) return { status: "opened", answer: answer("") }
    if (!book.can.includes("send")) return { status: "denied", answer: "" }
    const problem = problemOf(book, week, ask.out, ask.most, ratesFor(token))
    if (!problem.base.length || (week.stage === "open" && stranded(book, week) >= 0)) return { status: "stale", answer: "" }
    const response = await send("/api/work/assign", { method: "POST", cache: "no-store", credentials: "same-origin", redirect: "error", headers: { "content-type": "application/json", "x-norn-session": open.active.session, "x-norn-revision": open.active.revision }, body: JSON.stringify(problem) })
    if (response.status === 409) return { status: "stale", answer: "" }
    if (response.status === 429) return { status: "busy", answer: "" }
    if (response.status === 403) return { status: "denied", answer: "" }
    if (!response.ok) return { status: "failed", answer: "" }
    const result = await response.json() as AssignResult
    for (const option of result.options) if (breaks(problem, option.cells).length || JSON.stringify(score(problem, option.cells)) !== JSON.stringify(option.score)) throw Error("The schedule does not match its check")
    return { status: result.state, answer: answer(JSON.stringify(result)) }
  } catch (error) {
    return { status: error instanceof Missing ? "stale" : "failed", answer: "" }
  }
}

const engineRule = (code: string, week: string) => {
  const prefix = week.replace(/\.([A-Z])/, (_, letter: string) => "." + letter.toLowerCase()) + "."
  return code.startsWith(prefix) ? code.slice(prefix.length) : code.slice(code.lastIndexOf(".") + 1)
}

function sending(book: Book, week: Week, p: AssignProblem, cells: readonly AssignCell[], reason: string) {
  const { before, after } = neighbours(book, week), people = [...book.people].sort((a, b) => a.number - b.number).map(person => p.people.find(item => item.number === person.number)!)
  if (!before || !after) throw new Missing("weeks")
  const gaps = p.places.map((_, at) => at).filter(at => !cells.some(cell => cell.place === at))
  return { ids: { site: book.site.id, week: week.id, before: before.id, after: after.id }, input: { revision: week.revision, cells: inOrder(p.places, cells), gaps,
    gap_reason: gaps.length ? reason : "", earliest: people.map(person => person.earliest), latest: people.map(person => person.latest) } }
}

async function moveShift(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, facts: string, asked: Asked, target: string): Promise<Answered> {
  const [block = "", to = "", start = ""] = target.split(" "), placeAt = Number(/^p(\d{1,2})$/.exec(block)?.[1] ?? NaN), answered = (status: string, more: Partial<ScheduleResult> = {}): Answered => ({ status, block, ...more })
  try {
    const book = readBook(facts), week = pick(book, asked.week), ask = inWeek(asked, week.id), { result } = readAnswer(ask.answer, week), p = problemOf(book, week, [], -1, null), say = speaker(book, week, ask.locale), cells = shownCells(ask, week, p, result)
    const person = to === openRow ? null : Number(to)
    if (!p.places[placeAt] || (person !== null && !p.people.some(item => item.number === person))) throw Error("Invalid move")
    if (start.slice(0, 10) !== say.iso(p.places[placeAt]!.day)) return answered("elsewhere", { rule: { ...noRule(), day: say.day(p.places[placeAt]!.day), shift: say.shift(p.places[placeAt]!.shift) } })
    const next = [...cells.filter(cell => cell.place !== placeAt), ...(person === null ? [] : [{ person, place: placeAt }])]
    const old = new Set(breaks(p, cells).filter(item => item.rule !== "every_place_counted" && item.place !== placeAt).map(item => item.place)), judged = next.filter(cell => !old.has(cell.place))
    const open = await openWork(send, adapters, pin, ask.locale), plan = planOf(open, page), { ids, input } = sending(book, week, p, judged, ask.words.changes)
    const checked = await preflightAction(open.request, plan.actions.send, ids, input, crypto.randomUUID())
    if (checked.kind === "ready") return answered("allowed", { cells: keepCells(next) })
    if (checked.kind === "unknown") return answered("unknown")
    if (checked.code === "action.permission_denied" || checked.code.startsWith("authz.")) return answered("denied", { code: checked.code })
    if (/snapshot_moved|\.stale|\.changed$/.test(checked.code)) return answered("stale", { code: checked.code })
    const rule = engineRule(checked.code, plan.week), broken = breaks(p, judged).filter(item => item.rule === rule)
    const mine = broken.find(item => item.place === placeAt) ?? broken.find(item => item.person === person) ?? broken[0]
    const message = await refusalText(open, adapters, plan.week, checked.code, ask.locale)
    return answered("refused", { code: checked.code, message, rule: message ? noRule() : mine ? sayBreak(mine, p, say) : { ...noRule(), rule, name: person === null ? "" : say.person(person), day: say.day(p.places[placeAt]!.day), shift: say.shift(p.places[placeAt]!.shift) } })
  } catch { return answered("failed") }
}

const Lost = Schema.Struct({ token: Schema.String, action: Schema.String, ids: Schema.Record(Schema.String, Schema.String), input: Schema.Record(Schema.String, Schema.Unknown), at: Schema.String, stage: Schema.String })
export const lostKey = (ask: Omit<typeof Lost.Type, "token">) => digest([ask.action, ask.ids, ask.input, ask.at, ask.stage])
export const readLost = (text: string) => text === "" ? null : decodeStrict(Lost, JSON.parse(text))

export async function findLost(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, ask: { locale: string }, attempt: string): Promise<Answered> {
  try {
    const lost = readLost(attempt)
    if (!lost) return { status: "" }
    const open = await openWork(send, adapters, pin, ask.locale), input = lost.input as Parameters<typeof installedAction>[3]
    const known = await preflightAction(open.request, lost.action, lost.ids, input, lost.token)
    if (known.kind === "unknown") return { status: "unknown", attempt }
    const moved = known.kind === "ready" && (known.replay || (await startNow(open, page)).start.weeks.some(week => week.id === lost.ids.week && week.stage !== lost.stage))
    if (!moved) return { status: "", attempt }
    const result = await installedAction(open.request, lost.action, lost.ids, input, lost.token)
    return result.kind === "committed" ? { status: "replayed", receipt: result.receipt } : { status: result.kind === "refused" ? "" : "unknown", attempt }
  } catch { return { status: "unknown", attempt } }
}

async function actSchedule(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, facts: string, asked: Asked, known: "send" | "publish" | "giveBack", earlier: string): Promise<Answered> {
  const answered = (status: string, more: Partial<ScheduleResult> = {}): Answered => earlier && (status === "stale" || status === "failed") ? { status: "unknown", ...more, attempt: earlier } : { status, ...more }
  let started = false, attempt = earlier
  try {
    const open = await openWork(send, adapters, pin, asked.locale), { plan, book: live } = await bookOf(open, page)
    if (!live.can.includes(known)) return answered("denied")
    const book = readBook(facts), week = pick(book, asked.week), ask = inWeek(asked, week.id), reason = ask.reason.trim(), p = problemOf(book, week, [], -1, null), cells = shownCells(ask, week, p, readAnswer(ask.answer, week).result), { ids, input } = sending(book, week, p, cells, reason)
    const task: { ids: Record<string, string>; input: Parameters<typeof installedAction>[3] } = known === "send" ? { ids, input } : known === "publish" ? { ids, input: { revision: week.revision } } : { ids: { week: week.id }, input: { reason } }
    const about = { action: plan.actions[known], ...task, at: week.at, stage: week.stage }, lost = readLost(earlier), same = lost && await lostKey(lost) === await lostKey(about)
    if (!same && !sameFacts(live, facts)) return answered("stale")
    const token = same ? lost.token : await digest([open.active.actor, crypto.randomUUID(), about])
    attempt = JSON.stringify({ ...about, token })
    const submit: Send = (path, init) => { started = true; return open.request(path, init) }
    const result = await installedAction(submit, about.action, task.ids, task.input, token)
    if (result.kind === "committed") return answered(result.replayed ? "replayed" : "confirmed", { receipt: result.receipt })
    if (result.kind === "unknown" || result.kind === "sent") return answered("unknown", { attempt })
    if (/snapshot_moved|\.stale|\.changed$/.test(result.code)) return answered("stale", { code: result.code })
    if (result.code === "action.permission_denied" || result.code.startsWith("authz.")) return answered("denied", { code: result.code })
    const rule = engineRule(result.code, plan.week), broken = breaks(p, cells).find(item => item.rule === rule)
    const message = await refusalText(open, adapters, plan.week, result.code, ask.locale)
    return answered("refused", { code: result.code, message, rule: message ? noRule() : broken ? sayBreak(broken, p, speaker(book, week, ask.locale)) : { ...noRule(), rule } })
  } catch (error) {
    return answered(error instanceof Missing ? "stale" : started ? "unknown" : halted(error), { attempt: started ? attempt : earlier })
  }
}

export async function actOnSchedule(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, facts: string, raw: unknown, step: string, target: string, attempt: string): Promise<ScheduleResult> {
  const ask = decodeStrict(AskSchema, raw), known = decodeStrict(Schema.Literals(["solve", "pay", "move", "send", "publish", "giveBack"]), step)
  const answered = await (known === "solve" || known === "pay" ? solveSchedule(send, adapters, page, pin, facts, ask, known === "pay") : known === "move" ? moveShift(send, adapters, page, pin, facts, ask, target) : target === "again" ? findLost(send, adapters, page, pin, ask, attempt) : actSchedule(send, adapters, page, pin, facts, ask, known, attempt))
  return { answer: "", cells: "", block: "", receipt: "", code: "", message: "", step: known, rule: noRule(), attempt: "", ...answered }
}
