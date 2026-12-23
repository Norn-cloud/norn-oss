import type { Blueprint } from "../exact/blueprint.ts"
import { fieldMeasures } from "../exact/formula.ts"
import { projectModel } from "../exact/generated-model.ts"
import { recordAccess } from "../exact/records.ts"
import { isDeepStrictEqual } from "node:util"
import { refusesAll, type ReleaseDifference, type ReleaseStory, type RuleChange, type RuleEffect, type WriteFinding } from "../exact/release-review.ts"
import { reviewRows, ruleRow, type PastReport, type RuleRow } from "../exact/rule-table.ts"
import type { CellRow } from "../exact/work-items.ts"
import type { SourceModule } from "./source-modules.ts"
import { readSourceRules, sourceLabels, type SourceObject } from "./source-rules.ts"
import { impact } from "./studio-compile.ts"
import type { ReleaseChanges, Sides } from "./studio-release-changes.ts"
import type { WriteGap } from "./studio-findings.ts"
import { tryPastRecords, type ReadPast } from "./studio-past-records.ts"
import { assignedRoles, designFor, type Person } from "./studio-project.ts"
import { sourceApp, tryPast, type SourceTable } from "./studio-source-rules.ts"

type Changed = { arabic?: Record<string, string>; changes: RuleChange[]; app: string; object: string; actions: { id: string; label: string }[]; source: string; pair: { now: SourceObject; live: SourceObject } | null }
type Watch = (row: CellRow, refused: boolean, change: string) => void
export type CheckedEffect = RuleEffect & { hits: string[] }
export type StoryReaders = { past: ReadPast; pastOf: SourceTable["readPast"] }

const alike = (left: RuleRow | undefined, right: RuleRow | undefined) => JSON.stringify(left && bare(left)) === JSON.stringify(right && bare(right))
const bare = ({ key, label, arabic = "", on, person, either, off, parts }: RuleRow) => [key, label, arabic, on, person, either, off, parts.map(({ field, operator, value, other }) => [field, operator, value, other])]

function changedRules(live: Blueprint, project: Blueprint, modules: readonly SourceModule[]): Changed[] {
  const compare = (before: readonly RuleRow[], after: readonly RuleRow[], rest: Omit<RuleChange, "before" | "after">): RuleChange[] =>
    [...new Set([...after, ...before].map(row => row.key))].flatMap(key => {
      const old = before.find(row => row.key === key), next = after.find(row => row.key === key)
      return alike(old, next) ? [] : [{ ...rest, before: old ?? null, after: next ?? null }]
    })
  const edited = project.sourceRules?.length || live.sourceRules?.length
  const now = edited ? readSourceRules(modules, project.sourceRules ?? []) : [], then = edited ? readSourceRules(modules, live.sourceRules ?? []) : []
  return [
    ...now.flatMap((object): Changed[] => {
      const old = then.find(item => item.id === object.id)
      if (!old) return []
      const base = { app: sourceApp(object.id), object: object.label, actions: object.actions.map(({ id, label }) => ({ id, label })), arabic: sourceLabels(modules, object.id) }
      return [{ ...base, source: object.id, pair: { now: object, live: old }, changes: compare(old.rows, object.rows, { ...base, source: true, measures: object.fields }) }]
    }),
    ...project.objects.flatMap((object): Changed[] => {
      const old = live.objects.find(item => item.source === object.source)
      if (!old || object.kind !== "records" || old.kind !== "records") return []
      const base = { app: "object/" + object.source, object: object.name, actions: [{ id: "create", label: "Create" }, { id: "edit", label: "Edit" }, ...object.model.steps.map(step => ({ id: step.key, label: step.label }))] }
      return [{ ...base, source: object.source, pair: null, changes: compare(old.model.rules.map(ruleRow), object.model.rules.map(ruleRow), { ...base, source: false, measures: fieldMeasures(object.model.fields) }) }]
    }),
  ].filter(item => item.changes.length)
}

function withoutRules(live: Blueprint, project: Blueprint): Blueprint {
  const { sourceRules: _, ...rest } = project
  return {
    ...rest, ...(live.sourceRules ? { sourceRules: live.sourceRules } : {}),
    objects: project.objects.map(object => {
      const old = live.objects.find(item => item.source === object.source)
      if (!old || object.kind !== "records" || old.kind !== "records") return object
      const kept = object.model.rules.flatMap(rule => old.model.rules.find(item => item.key === rule.key) ?? [])
      return { ...object, model: { ...object.model, rules: [...kept, ...old.model.rules.filter(rule => !kept.includes(rule))] } }
    }),
  }
}

const plainChanges = (live: Blueprint, project: Blueprint, modules: readonly SourceModule[]) => impact({ ...live, duties: project.duties, groups: project.groups }, withoutRules(live, project), modules, Infinity)

export const listedChanges = ({ live, project }: Sides, modules: readonly SourceModule[]) =>
  [plainChanges(live, project, modules), changedRules(live, project, modules).flatMap(item => item.changes)]

export function releaseStory(live: Blueprint, project: Blueprint, modules: readonly SourceModule[], given: ReleaseChanges & { gains: string[]; losses: string[]; model: string[]; concerns: string[]; effects?: RuleEffect[]; gaps?: WriteGap[]; differs?: ReleaseDifference[]; released?: boolean }): ReleaseStory {
  const own = new Set([...project.objects.map(object => object.source), ...(project.modules ?? []).map(module => module.namespace)])
  return {
    access: given.access, unknown: given.unknown, failed: false, released: !!given.released, checked: !!given.effects, rules: changedRules(live, project, modules).flatMap(item => item.changes),
    changes: [...given.model, ...plainChanges(live, project, modules)], effects: given.effects ?? [], gains: given.gains, losses: given.losses,
    findings: (given.gaps ?? []).map(({ action, object, type }): WriteFinding => {
      const [namespace = "", name = ""] = type.split(".")
      return { action, object, app: !own.has(namespace) ? "" : project.objects.some(item => item.source === namespace) ? "object/" + namespace : sourceApp(namespace + "." + name) }
    }),
    concerns: given.concerns, differs: given.differs ?? [],
  }
}

function waitingFor(model: ReturnType<typeof projectModel>, type: string) {
  const gates = model.actions.flatMap(action => action.bindings.filter(binding => binding.mode !== "produce" && binding.objectType === type).flatMap(binding => {
    const needs = action.needs.filter(need => need.binding === binding.name && !need.other)
    return needs.length ? [needs] : []
  }))
  return gates.length ? (row: CellRow) => gates.some(needs => needs.every(need => (row.values[need.property] === need.value) !== need.not)) : undefined
}

export async function ruleEffects(live: Blueprint, project: Blueprint, modules: readonly SourceModule[], artifacts: string, people: Person[], readers: StoryReaders): Promise<CheckedEffect[]> {
  const changed = changedRules(live, project, modules)
  if (!changed.length) return []
  const model = projectModel(JSON.parse(artifacts))
  const effects: CheckedEffect[] = []
  for (const { app, object, actions, source, pair, changes, arabic } of changed) {
    const record = pair ? undefined : project.objects.find(item => item.source === source)!, type = pair ? source : source + ".Record"
    const access = record && recordAccess(record), touched = changes.flatMap(item => [item.before, item.after]).flatMap(row => row ? row.on.split("+") : [])
    const steps = actions.filter(action => touched.includes("all") || touched.includes(action.id))
    const allowed = new Set(steps.flatMap(step => access ? access.actions.find(item => item.key === step.id)?.roles ?? [] : model.actions.find(item => item.id === source.split(".")[0] + "." + step.id)?.roles ?? []))
    const base = { app, object: pair ? model.objects.find(item => item.type === type)?.plural ?? object : object, steps: steps.map(step => step.label), people: people.filter(person => assignedRoles(project, person.id).some(role => allowed.has(role))).map(person => person.name), ...(arabic ? { arabic } : {}) }
    const rows = pair ? pair.now.rows : record!.model.rules.map(ruleRow), shut = reviewRows(rows, pair ? pair.now.fields : fieldMeasures(record!.model.fields), steps.map(step => step.id)).blocked
    const blocked = steps.filter(step => shut.includes(step.id)).map(step => step.label)
    const open = waitingFor(model, type), waiting = { fits: [] as string[], refused: [] as string[], freed: [] as string[] }
    const hits: string[] = []
    const watch: Watch = (row, refused, change) => {
      const id = String(row.values.reference ?? row.id)
      if (refused) hits.push(id)
      if (!open?.(row)) return
      if (refused) waiting.refused.push(id)
      else waiting.fits.push(id)
      if (change === "freed") waiting.freed.push(id)
    }
    try {
      const past: PastReport = pair ? await tryPast(pair.now, pair.live, await readers.pastOf(source), "", app, () => [], watch)
        : await tryPastRecords(designFor(record!, record!.name, "Company", app), people, await readers.past(source), "", () => [], watch)
      effects.push({ ...base, past: { ...past, records: [] }, problem: "", blocked, waiting: open ? waiting : null, hits })
    } catch (error) {
      effects.push({ ...base, past: null, problem: error instanceof Error ? error.message : "Try again.", blocked, waiting: null, hits: [] })
    }
  }
  return effects
}

const beyond = (left: string[], ...right: string[][]) => {
  const known = new Set(right.flat())
  return left.filter(id => !known.has(id))
}
const told = (effect: CheckedEffect) => {
  const { past, waiting, problem, blocked, steps, people } = effect
  return [problem, blocked, steps, people, refusesAll(effect), past && [past.missing, past.broken, past.silent, past.freed], waiting && [...waiting.freed].sort()]
}

export function differences(before: CheckedEffect[], after: CheckedEffect[], rest: boolean): ReleaseDifference[] {
  const found = after.flatMap((effect, index): ReleaseDifference[] => {
    const old = before[index], { object, arabic } = effect
    const base = { object, ...(arabic ? { arabic } : {}), refused: [], accepted: [], waiting: [], settled: [] }
    if (!old) return [base]
    const held = effect.waiting?.refused ?? [], earlier = old.waiting?.refused ?? []
    const refused = beyond(effect.hits, old.hits), accepted = beyond(old.hits, effect.hits)
    const waiting = beyond(held, earlier, refused), settled = beyond(earlier, held, accepted)
    const listed = refused.length + accepted.length + waiting.length + settled.length
    if (listed && !effect.past?.skipped && !old.past?.skipped) return [{ ...base, refused, accepted, waiting, settled }]
    return listed || !isDeepStrictEqual(told(effect), told(old)) ? [base] : []
  })
  return found.length || !rest ? found : [{ object: "", refused: [], accepted: [], waiting: [], settled: [] }]
}
