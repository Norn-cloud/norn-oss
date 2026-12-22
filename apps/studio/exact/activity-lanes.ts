import type { ActivityEntry, ActivityFeed, ActivityLine, ActivityRow } from "./activity.ts"
import { laneData, type LaneBarInput, type LaneInput, type LaneMarkInput, type LanesData } from "./lanes.ts"

export type ActivityAbout = { key: string; label: string; icon: string }
export type ActivityStage = { key: string; id: string; label: string; start: number | null; end: number | null }
export type ActivityLaneInput = { about: ReadonlyMap<string, ActivityAbout>; stages: readonly ActivityStage[] }
export type StepLine = { entry: ActivityEntry; line: ActivityLine; id: string; final: boolean }

const shownLanes = 12
const minuteMs = 60000
const nothing: LanesData = { ready: false, more: 0, now: -1, first: "", last: "", lanes: [] }

export function stagesOf(steps: readonly StepLine[]): ActivityStage[] {
  const chains = Map.groupBy(steps, ({ entry }) => entry.type + "/" + entry.id), stages: ActivityStage[] = []
  for (const [key, chain] of chains) {
    const steps = chain.toSorted((a, b) => a.entry.change!.at - b.entry.change!.at || a.entry.change!.commit - b.entry.change!.commit)
    const raw = (step: StepLine) => step.entry.change!.fields.find(field => field.property === step.line.id)!
    const add = (step: StepLine, label: string, start: number | null, end: number | null) => { if (label) stages.push({ key, id: step.id, label, start, end }) }
    if (steps[0]!.line.state === "changed") add(steps[0]!, steps[0]!.line.before, null, steps[0]!.entry.change!.at)
    steps.forEach((step, place) => {
      const next = steps[place + 1], start = step.entry.change!.at
      if (next ? raw(next).before === raw(step).after : !step.final) add(step, step.line.after, start, next?.entry.change!.at ?? null)
    })
  }
  return stages
}

export function activityLanes(feed: ActivityFeed, look: { by: string; find: string; from: number; to: number; locale: string }, nobody: string): { lanes: LanesData; undated: boolean } {
  const from = look.to > look.from ? look.from : feed.from, to = Math.max(look.to > look.from ? look.to : feed.to, from + minuteMs)
  if (feed.from <= 0) return { lanes: nothing, undated: false }
  const rows = feed.days.flatMap(day => day.rows), dated = rows.filter(row => !row.date && row.at >= from && row.at < to), person = look.by === "person"
  const about = (row: ActivityRow): ActivityAbout => person ? { key: row.by, label: row.by || nobody, icon: row.icon === "timer" ? "timer" : "people" } : feed.about.get(row.id)!
  const wanted = look.find.trim().toLocaleLowerCase(look.locale), found = new Map<string, LaneInput>()
  for (const row of dated) {
    const { key, label, icon } = about(row), id = "lane-" + key
    if (!found.has(id) && label.toLocaleLowerCase(look.locale).includes(wanted)) found.set(id, { id, label, icon, initials: person ? row.initials : "" })
  }
  const lanes = [...found.values()].slice(0, shownLanes), kept = new Set(lanes.map(lane => lane.id)), last = new Map<string, string>()
  const marks = dated.toReversed().flatMap((row): LaneMarkInput[] => {
    const lane = "lane-" + about(row).key
    if (!kept.has(lane)) return []
    const before = last.get(lane)
    last.set(lane, row.by)
    return [{ id: row.id, lane, at: row.at, title: row.title, detail: row.note, initials: person || before === row.by ? "" : row.initials, icon: row.icon, tone: row.tone, refused: row.kind === "refused" }]
  })
  const bars = person ? [] : feed.stages.flatMap(({ key, id, label, start, end }, place): LaneBarInput[] =>
    kept.has("lane-" + key) ? [{ id: id + "#stage-" + place, lane: "lane-" + key, label, tone: "neutral", start, end }] : [])
  return { lanes: lanes.length ? laneData({ lanes, marks, bars, more: found.size - lanes.length, from, to, now: feed.to - 1, locale: look.locale }) : nothing, undated: rows.some(row => !!row.date) }
}
