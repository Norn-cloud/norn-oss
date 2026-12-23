import * as Schema from "effect/Schema"
import { arabic, clock, dateAfter, findLost, lastWeek, lostKey, noRule, readLost, readStart, startNow, weekDays, type Answered, type ScheduleResult, type Start, type Week } from "./assign.ts"
import type { SetupStep } from "./assign-model.ts"
import { halted, localeText, Missing, openWork, refusalText } from "./decide.ts"
import { installedAction } from "./installed.ts"
import { localDate, localShortDate } from "./record-model.ts"
import { decodeStrict } from "./studio-schema.ts"
import { digest, type WorkAdapter } from "./work-items.ts"
import type { Send } from "./work-session.ts"

const Short = Schema.String.check(Schema.isMaxLength(200))
const AskSchema = Schema.Struct({ week: Short, source: Short, locale: localeText })
type Ask = typeof AskSchema.Type
type Site = NonNullable<Start["site"]>

type Choice = { id: string; label: string }
export type RosterView = {
  state: "ready" | "missing"; site: string; weeks: Choice[]; week: string; title: string; past: boolean; sources: Choice[]; source: string
  days: string[]; lines: { id: string; label: string; hours: string; counts: string[] }[]; total: number; noRide: boolean; until: string
}
export const blankRoster = (): RosterView => ({ state: "missing", site: "", weeks: [], week: "", title: "", past: false, sources: [], source: "", days: [], lines: [], total: 0, noRide: false, until: "" })

const pastWeeks = 12, empty = "empty"
const today = () => new Date().toISOString().slice(0, 10)
const span = (monday: string, locale: string) => {
  const say = (date: string) => date.slice(0, 4) === today().slice(0, 4) ? localShortDate(date, locale) : localDate(date, locale)
  return (arabic(locale) ? "\u200f" : "") + say(monday) + " – " + say(dateAfter(monday, 6))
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
      return { id: String(group), label: word(kind) + (arabic(ask.locale) ? "، " : ", ") + word(site.skillNames[skill]), hours: kind ? clock(kind.starts) + "–" + clock(kind.ends) : "",
        counts: weekDays.map(day => String(places.filter(place => place.day === day && place.shift === shift && place.skill === skill).length || "")) }
    }), total: places.length, noRide: places.some(place => needsRide(site, place) && !source?.rides.some(ride => ride.day === place.day && ride.shift === place.shift)),
    until: localDate(dateAfter(mondays(site).at(-1)?.monday ?? now, 6), ask.locale),
  }
}

async function openWeek(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, facts: string, ask: Ask, earlier: string): Promise<Answered> {
  const answered = ({ status, ...more }: Answered): Answered => earlier && (status === "stale" || status === "failed") ? { status: "unknown", ...more, attempt: earlier } : { status, ...more }
  let started = false, attempt = earlier
  try {
    const seen = readStart(facts), open = await openWork(send, adapters, pin, ask.locale), { plan, start } = await startNow(open, page), action = plan.actions.openWeek
    if (!action || !start.can.includes("openWeek")) return { status: "denied" }
    if (!seen.site) return answered({ status: "stale" })
    const { chosen, source } = chooseWeek({ site: seen.site, weeks: seen.weeks }, ask)
    if (!chosen) return { status: "refused", block: "week", message: "none" }
    const places = source?.places ?? [], ids = { site: seen.site.id, week: "week-" + chosen.monday }
    const input = { code: chosen.monday, number: chosen.number, monday: chosen.monday, places, starts: places.map(place => place.starts), ends: places.map(place => place.ends), rides: source?.rides ?? [] }
    const about = { action, ids, input, at: "", stage: "" }, lost = readLost(earlier), same = lost && await lostKey(lost) === await lostKey(about)
    const taken = (weeks: readonly Week[]) => weeks.find(week => week.firstDay === chosen.number * 7)
    if (!same) {
      const before = taken(start.weeks)
      if (before) return { status: "refused", block: "week", message: "taken", answer: before.id }
      if (JSON.stringify([seen.site.id, seen.site.calendar, seen.site.shifts, source]) !== JSON.stringify([start.site?.id, start.site?.calendar, start.site?.shifts, start.weeks.find(week => week.id === source?.id)])) return answered({ status: "stale" })
    }
    const token = same ? lost.token : await digest([open.active.actor, crypto.randomUUID(), about])
    attempt = JSON.stringify({ ...about, token })
    const submit: Send = (path, init) => { started = true; return open.request(path, init) }
    const result = await installedAction(submit, action, ids, input, token)
    if (result.kind === "committed") return { status: result.replayed ? "replayed" : "confirmed", receipt: result.receipt, answer: ids.week }
    if (result.kind === "unknown") return { status: "unknown", code: result.code, attempt }
    if (result.kind === "sent") return { status: "unknown", attempt }
    if (result.code === "action.permission_denied" || result.code.startsWith("authz.")) return { status: "denied", code: result.code }
    const since = taken((await startNow(open, page)).start.weeks)
    if (since) return { status: "refused", block: "week", message: "taken", answer: since.id, code: result.code }
    if (/\.not_monday$/.test(result.code)) return { status: "refused", block: "week", message: "calendar", code: result.code }
    if (/snapshot_moved|\.stale$/.test(result.code)) return answered({ status: "stale", code: result.code })
    return { status: "refused", code: result.code, message: await refusalText(open, adapters, plan.week, result.code, ask.locale) }
  } catch (error) {
    return answered({ status: error instanceof Missing ? "stale" : started ? "unknown" : halted(error), attempt: started ? attempt : earlier })
  }
}

const steps = { openWeek } satisfies Record<SetupStep, typeof openWeek>

export async function actRoster(send: Send, adapters: readonly WorkAdapter[], page: string, pin: string, facts: string, raw: unknown, step: string, text: string, attempt: string): Promise<ScheduleResult> {
  const ask = decodeStrict(AskSchema, raw), known = decodeStrict(Schema.Literals(["openWeek"]), step)
  const lost = text === "again" ? readLost(attempt) : null
  const answered = lost ? { answer: lost.ids.week ?? "", ...await findLost(send, adapters, page, pin, ask, attempt) } : await steps[known](send, adapters, page, pin, facts, ask, attempt)
  return { answer: "", cells: "", block: "", receipt: "", code: "", message: "", step: known, rule: noRule(), attempt: "", ...answered }
}
