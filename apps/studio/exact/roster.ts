import * as Schema from "effect/Schema"
import { arabic, clock, dateAfter, findLost, lastWeek, lostKey, noRule, readLost, readStart, spoken, startNow, weekDays, type Answered, type ScheduleResult, type Start, type Week } from "./assign.ts"
import type { SetupStep } from "./assign-model.ts"
import { localeText, Missing, openWork } from "./decide.ts"
import { installedAction } from "./installed.ts"
import { localDate, localShortDate } from "./record-model.ts"
import { decodeStrict } from "./studio-schema.ts"
import { digest, type WorkAdapter } from "./work-items.ts"
import type { Send } from "./work-session.ts"

const Short = Schema.String.check(Schema.isMaxLength(200))
const AskSchema = Schema.Struct({ week: Short, source: Short, day: Short, shift: Short, skill: Short, count: Short, locale: localeText })
type Ask = typeof AskSchema.Type
type Site = NonNullable<Start["site"]>

type Choice = { id: string; label: string }
export type RosterView = {
  state: "ready" | "missing"; site: string; weeks: Choice[]; week: string; title: string; past: boolean; sources: Choice[]; source: string
  days: string[]; lines: { id: string; shift: string; hours: string; skill: string; counts: string[] }[]; total: number; noRide: boolean; until: string; more: MorePlaces
}
type MorePlaces = { days: Choice[]; day: string; shifts: Choice[]; shift: string; skills: Choice[]; skill: string; counts: Choice[]; count: string; now: number; after: number; all: number; most: number; noRide: boolean; sent: boolean }
const blankMore = (): MorePlaces => ({ days: [], day: "", shifts: [], shift: "", skills: [], skill: "", counts: [], count: "", now: 0, after: 0, all: 0, most: mostPlaces, noRide: false, sent: false })
export const blankRoster = (): RosterView => ({ state: "missing", site: "", weeks: [], week: "", title: "", past: false, sources: [], source: "", days: [], lines: [], total: 0, noRide: false, until: "", more: blankMore() })

const pastWeeks = 12, mostPlaces = 96, mostAtOnce = 8, empty = "empty"
const today = () => new Date().toISOString().slice(0, 10)
const span = (monday: string, locale: string) => {
  const say = (date: string) => date.slice(0, 4) === today().slice(0, 4) ? localShortDate(date, locale) : localDate(date, locale)
  return say(monday) + " – " + say(dateAfter(monday, 6))
}

function mondays(site: Site) {
  return site.calendar.flatMap((date, day) => day % 7 === 0 && day / 7 <= lastWeek ? [{ number: day / 7, monday: date }] : [])
}

function chooseWeek({ site, weeks }: { site: Site; weeks: readonly Week[] }, ask: Ask) {
  const taken = new Set(weeks.map(week => week.firstDay)), now = today(), all = mondays(site), over = all.filter(item => dateAfter(item.monday, 6) < now).length
  const free = all.filter((item, at) => (at >= over - pastWeeks || String(item.number) === ask.week) && !taken.has(item.number * 7))
  const chosen = free.find(item => String(item.number) === ask.week) ?? free.find(item => dateAfter(item.monday, 6) >= now) ?? free.at(-1)
  const held = [...weeks].sort((a, b) => a.firstDay - b.firstDay).filter(week => week.places.length)
  const source = ask.source === empty ? undefined : held.find(week => week.id === ask.source) ?? (chosen ? held.findLast(week => week.firstDay < chosen.number * 7) : undefined) ?? held.at(-1)
  return { free, chosen, held, source, now }
}

function choosePlaces({ site, weeks }: { site: Site; weeks: readonly Week[] }, ask: Ask) {
  const week = weeks.find(item => item.id === ask.week), at = (text: string, length: number) => /^\d{1,2}$/.test(text) && Number(text) < length ? Number(text) : -1
  const day = at(ask.day, 7), shift = at(ask.shift, site.shifts.length), skill = at(ask.skill, site.skillNames.length), room = Math.min(mostAtOnce, mostPlaces - (week?.places.length ?? 0))
  const count = Math.max(0, Math.min(room, at(ask.count, mostAtOnce + 1))), kind = site.shifts[shift]
  const place = day < 0 || !kind || skill < 0 ? undefined : { day, shift, starts: day * 1440 + kind.starts, ends: day * 1440 + kind.ends, skill }
  return { week, day, shift, skill, room, count, place }
}

const needsRide = (site: Site, place: Week["places"][number]) => place.ends - place.day * 1440 > site.lateFrom

export function previewRoster(text: string, raw: unknown): RosterView {
  const ask = decodeStrict(AskSchema, raw)
  if (!text) return blankRoster()
  const start = readStart(text), { site } = start
  if (!site) return blankRoster()
  const { free, chosen, held, source, now } = chooseWeek({ site, weeks: start.weeks }, ask), word = (item: { en: string; ar: string } | undefined) => item ? arabic(ask.locale) ? item.ar : item.en : ""
  const short = new Intl.DateTimeFormat(ask.locale, { weekday: "short", timeZone: "UTC" }), places = source?.places ?? []
  const groups = [...new Set(places.map(place => place.shift * 10 + place.skill))].sort((a, b) => a - b)
  return {
    state: "ready", site: site.name, weeks: free.map(item => ({ id: String(item.number), label: span(item.monday, ask.locale) })), week: chosen ? String(chosen.number) : "", title: chosen ? span(chosen.monday, ask.locale) : "",
    past: !!chosen && dateAfter(chosen.monday, 6) < now, sources: held.toReversed().map(week => ({ id: week.id, label: span(week.monday, ask.locale) })), source: source?.id ?? empty,
    days: weekDays.map(day => short.format(new Date(Date.parse("2026-01-05T00:00:00Z") + day * 86400000))),
    lines: groups.map(group => {
      const shift = Math.floor(group / 10), skill = group % 10, kind = site.shifts[shift]
      return { id: String(group), shift: word(kind), hours: kind ? clock(kind.starts) + "–" + clock(kind.ends) : "", skill: word(site.skillNames[skill]),
        counts: weekDays.map(day => String(places.filter(place => place.day === day && place.shift === shift && place.skill === skill).length || "")) }
    }), total: places.length, noRide: places.some(place => needsRide(site, place) && !source?.rides.some(ride => ride.day === place.day && ride.shift === place.shift)),
    until: localDate(dateAfter(mondays(site).at(-1)?.monday ?? now, 6), ask.locale), more: morePlaces(start.weeks, site, ask),
  }
}

function morePlaces(weeks: readonly Week[], site: Site, ask: Ask): MorePlaces {
  const { week, day, shift, skill, room, count, place } = choosePlaces({ site, weeks }, ask), say = (at: number) => at < 0 ? "" : String(at), word = (item: { en: string; ar: string }) => arabic(ask.locale) ? item.ar : item.en
  if (!week) return blankMore()
  const long = new Intl.DateTimeFormat(ask.locale, { weekday: "long", timeZone: "UTC" }), now = week.places.filter(item => item.day === day && item.shift === shift && item.skill === skill).length
  return {
    days: weekDays.map(at => ({ id: String(at), label: long.format(new Date(dateAfter(week.monday, at) + "T00:00:00Z")) + " · " + localShortDate(dateAfter(week.monday, at), ask.locale) })), day: say(day),
    shifts: site.shifts.map((item, at) => ({ id: String(at), label: word(item) + " · " + clock(item.starts) + "–" + clock(item.ends) })), shift: say(shift), skills: site.skillNames.map((item, at) => ({ id: String(at), label: word(item) })), skill: say(skill),
    counts: Array.from({ length: Math.max(0, room) }, (_, at) => ({ id: String(at + 1), label: String(at + 1) })), count: count ? String(count) : "", now, after: now + count, all: week.places.length, most: mostPlaces,
    noRide: !!place && needsRide(site, place) && !week.rides.some(ride => ride.day === day && ride.shift === shift), sent: week.stage !== "open",
  }
}

async function addPlaces(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, facts: string, ask: Ask, earlier: string): Promise<Answered> {
  let started = false, attempt = earlier
  try {
    const seen = readStart(facts), open = await openWork(send, adapters, pin, ask.locale), { plan, start } = await startNow(open, page), action = plan.actions.addPlaces
    if (!action || !start.can.includes("addPlaces")) return { status: "denied" }
    if (!seen.site || !start.site) return { status: "stale" }
    const { week, count, place } = choosePlaces({ site: seen.site, weeks: seen.weeks }, ask), live = start.weeks.find(item => item.id === week?.id)
    if (!week || !place || !count) return { status: "failed" }
    const input = { revision: week.revision, places: Array.from({ length: count }, () => place), starts: Array.from({ length: count }, () => place.starts), ends: Array.from({ length: count }, () => place.ends) }
    const about = { action, ids: { week: week.id }, input, at: "", stage: String(week.places.length) }, lost = readLost(earlier), same = lost && await lostKey(lost) === await lostKey(about)
    if (!same && live && live.stage !== "open") return { status: "refused", message: "sent" }
    if (!same && JSON.stringify([seen.site.shifts, week.places, week.revision]) !== JSON.stringify([start.site.shifts, live?.places, live?.revision])) return { status: "stale" }
    const token = same ? lost.token : await digest([open.active.actor, crypto.randomUUID(), about])
    attempt = JSON.stringify({ ...about, token })
    const submit: Send = (path, init) => { started = true; return open.request(path, init) }
    const result = await installedAction(submit, action, about.ids, input, token)
    if (result.kind === "committed") return { status: result.replayed ? "replayed" : "confirmed", receipt: result.receipt, answer: week.id }
    if (result.kind === "unknown") return { status: "unknown", code: result.code, attempt }
    if (result.code === "action.permission_denied" || result.code.startsWith("authz.")) return { status: "denied", code: result.code }
    if (/\.already_sent$/.test(result.code)) return { status: "refused", message: "sent", code: result.code }
    if (/snapshot_moved|\.stale|\.changed$/.test(result.code)) return { status: "stale", code: result.code }
    return { status: "refused", code: result.code, message: await spoken(open, result.code, ask.locale) }
  } catch (error) {
    return { status: error instanceof Missing ? "stale" : started ? "unknown" : "failed", attempt: started ? attempt : earlier }
  }
}

async function openWeek(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, facts: string, ask: Ask, earlier: string): Promise<Answered> {
  let started = false, attempt = earlier
  try {
    const seen = readStart(facts), open = await openWork(send, adapters, pin, ask.locale), { plan, start } = await startNow(open, page), action = plan.actions.openWeek
    if (!action || !start.can.includes("openWeek")) return { status: "denied" }
    if (!seen.site || !start.site) return { status: "stale" }
    const { chosen, source } = chooseWeek({ site: seen.site, weeks: seen.weeks }, ask)
    if (!chosen) return { status: "refused", block: "week", message: "none" }
    const taken = (weeks: readonly Week[]) => weeks.find(week => week.firstDay === chosen.number * 7)
    const before = taken(start.weeks)
    if (before) return { status: "refused", block: "week", message: "taken", answer: before.id }
    if (JSON.stringify([seen.site.calendar, seen.site.shifts, source]) !== JSON.stringify([start.site.calendar, start.site.shifts, start.weeks.find(week => week.id === source?.id)])) return { status: "stale" }
    const places = source?.places ?? [], ids = { site: start.site.id, week: "week-" + chosen.monday }
    const input = { code: chosen.monday, number: chosen.number, monday: chosen.monday, places, starts: places.map(place => place.starts), ends: places.map(place => place.ends), rides: source?.rides ?? [] }
    const submit: Send = (path, init) => { started = true; return open.request(path, init) }
    const about = { action, ids, input, at: "", stage: "" }, lost = readLost(earlier)
    const token = lost && await lostKey(lost) === await lostKey(about) ? lost.token : await digest([open.active.actor, crypto.randomUUID(), about])
    attempt = JSON.stringify({ ...about, token })
    const result = await installedAction(submit, action, ids, input, token)
    if (result.kind === "committed") return { status: result.replayed ? "replayed" : "confirmed", receipt: result.receipt, answer: ids.week }
    if (result.kind === "unknown") return { status: "unknown", code: result.code, attempt }
    if (result.code === "action.permission_denied" || result.code.startsWith("authz.")) return { status: "denied", code: result.code }
    const since = taken((await startNow(open, page)).start.weeks)
    if (since) return { status: "refused", block: "week", message: "taken", answer: since.id, code: result.code }
    if (/\.not_monday$/.test(result.code)) return { status: "refused", block: "week", message: "calendar", code: result.code }
    if (/snapshot_moved|\.stale$/.test(result.code)) return { status: "stale", code: result.code }
    return { status: "refused", code: result.code, message: await spoken(open, result.code, ask.locale) }
  } catch (error) {
    return { status: error instanceof Missing ? "stale" : started ? "unknown" : "failed", attempt: started ? attempt : earlier }
  }
}

const steps = { openWeek, addPlaces } satisfies Record<SetupStep, typeof openWeek>

export async function actRoster(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, facts: string, raw: unknown, step: string, text: string, attempt: string): Promise<ScheduleResult> {
  const ask = decodeStrict(AskSchema, raw), known = decodeStrict(Schema.Literals(["openWeek", "addPlaces"]), step)
  const lost = text === "again" ? readLost(attempt) : null
  const answered = lost ? { answer: lost.ids.week ?? "", ...await findLost(send, adapters, pin, ask, attempt) } : await steps[known](send, adapters, page, pin, facts, ask, attempt)
  return { answer: "", cells: "", block: "", receipt: "", code: "", message: "", step: known, rule: noRule(), attempt: "", ...answered }
}
