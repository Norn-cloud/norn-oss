import type { Blueprint } from "../exact/blueprint.ts"
import type { DraftType } from "../exact/studio-schema.ts"
import { fieldMeasures } from "../exact/formula.ts"
import { projectModel } from "../exact/generated-model.ts"
import { recordAccess } from "../exact/records.ts"
import { isDeepStrictEqual } from "node:util"
import { refusesAll, type AccessGap, type PageChange, type ReleaseDifference, type ReleaseStory, type RuleChange, type RuleEffect, type WriteFinding } from "../exact/release-review.ts"
import { reviewRows, ruleRow, type PastReport, type RuleRow } from "../exact/rule-table.ts"
import type { CellRow } from "../exact/work-items.ts"
import type { OpenPage } from "./applet-files.ts"
import { names } from "./studio-form.ts"
import type { SourceModule } from "./source-modules.ts"
import { readSourceRules, sourceLabels, type SourceObject } from "./source-rules.ts"
import { impact } from "./studio-compile.ts"
import type { ReleaseChanges, Sides } from "./studio-release-changes.ts"
import type { WriteGap } from "./studio-findings.ts"
import { tryPastRecords, type ReadPast } from "./studio-past-records.ts"
import { assignedRoles, designFor, type Person } from "./studio-project.ts"
import { roleLabels } from "./studio-access-map.ts"
import { rightChanges, rightNames, rightsOf, rightsTable, type NameOf } from "./studio-rights.ts"
import type { Closed } from "./studio-closed.ts"
import { sourceApp, tryPast, type SourceTable } from "./studio-source-rules.ts"

type Changed = { arabic?: Record<string, string>; changes: RuleChange[]; app: string; object: string; actions: { id: string; label: string }[]; source: string; pair: { now: SourceObject; live: SourceObject } | null }
const spaced = (name: string) => names(name.replace(/([a-z0-9])([A-Z])/g, "$1 $2"))
type Watch = (row: CellRow, refused: boolean, change: string) => void
export type CheckedEffect = RuleEffect & { hits: string[] }
export type Turn = <Answer>(work: () => Promise<Answer>) => Promise<Answer>
export type StoryReaders = { past: ReadPast; pastOf: SourceTable["readPast"]; closed: Closed; hurry?: () => void; turn?: Turn }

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

export function releaseStory(live: Blueprint, project: Blueprint, modules: readonly SourceModule[], given: ReleaseChanges & { gains: string[]; losses: string[]; pages?: PageChange[]; unsure?: AccessGap[]; concerns: string[]; effects?: RuleEffect[]; gaps?: WriteGap[]; differs?: ReleaseDifference[]; released?: boolean }): ReleaseStory {
  const own = new Set([...project.objects.map(object => object.source), ...(project.modules ?? []).map(module => module.namespace)])
  return {
    access: given.access, unknown: given.unknown, failed: false, released: !!given.released, checked: !!given.effects, rules: changedRules(live, project, modules).flatMap(item => item.changes),
    changes: [...modelText(live, project), ...plainChanges(live, project, modules)], effects: given.effects ?? [], gains: given.gains, losses: given.losses,
    findings: (given.gaps ?? []).map(({ action, object, type }): WriteFinding => {
      const [namespace = "", name = ""] = type.split(".")
      return { action, object, app: !own.has(namespace) ? "" : project.objects.some(item => item.source === namespace) ? "object/" + namespace : sourceApp(namespace + "." + name) }
    }),
    pages: given.pages ?? [], unsure: given.unsure ?? [], concerns: given.concerns, differs: given.differs ?? [], closed: [],
  }
}

const inside = (type: DraftType): DraftType => type.kind === "option" ? type.inner : type

function modelText(live: Blueprint, project: Blueprint): string[] {
  const before = new Map((live.domains ?? []).map(domain => [domain.namespace, domain])), after = new Map((project.domains ?? []).map(domain => [domain.namespace, domain]))
  const named = (id: string) => { const domain = after.get(id) ?? before.get(id)!; return domain.name || spaced(domain.namespace) }
  return [
    ...[...before.keys()].filter(id => !after.has(id)).map(id => "The model " + named(id) + " is removed."),
    ...[...after].flatMap(([id, domain]) => {
      const old = before.get(id), told: string[] = []
      if (!old) return ["The model " + named(id) + " is new."]
      if (isDeepStrictEqual(old, domain)) return []
      const { objects: _, ...rest } = domain, { objects: __, ...oldRest } = old
      let other = !isDeepStrictEqual(rest, oldRest)
      for (const object of old.objects) if (!domain.objects.some(item => item.name === object.name)) told.push("The object " + spaced(object.name) + " is removed from " + named(id) + ".")
      for (const object of domain.objects) {
        const was = old.objects.find(item => item.name === object.name), title = spaced(object.name)
        if (!was) { told.push("The object " + title + " is new in " + named(id) + "."); continue }
        const { fields, ...shape } = object, { fields: earlier, ...oldShape } = was
        other ||= !isDeepStrictEqual(shape, oldShape) || (isDeepStrictEqual(fields.map(field => field.name).sort(), earlier.map(field => field.name).sort()) && !isDeepStrictEqual(fields.map(field => field.name), earlier.map(field => field.name)))
        for (const field of earlier) if (!fields.some(item => item.name === field.name)) told.push("The field " + spaced(field.name) + " is removed from " + title + " in " + named(id) + ".")
        for (const field of fields) {
          const prior = earlier.find(item => item.name === field.name)
          const open = field.type.kind === "option", wasOpen = prior?.type.kind === "option"
          if (!prior) told.push(open ? "New optional field on " + title + ": " + spaced(field.name) + "." : "New required field on " + title + ": " + spaced(field.name) + ".")
          else if (open !== wasOpen && isDeepStrictEqual({ ...prior, type: inside(prior.type) }, { ...field, type: inside(field.type) })) told.push(spaced(field.name) + (open ? " becomes optional on " : " becomes required on ") + title + ".")
          else if (!isDeepStrictEqual(prior, field)) told.push("The field " + spaced(field.name) + " changes on " + title + " in " + named(id) + ".")
        }
      }
      return [...told, ...(other || !told.length ? ["Other parts of the model " + named(id) + " change. They are listed under Technical details."] : [])]
    }),
  ]
}

export type AccessSide = { blueprint: Blueprint; artifacts: readonly unknown[]; roles: (person: string) => string[]; pages: (roles: readonly string[]) => OpenPage[] }

export function personChanges(live: AccessSide, project: AccessSide, modules: readonly SourceModule[], people: readonly Person[], actor: string, own: NameOf): { pages: PageChange[]; unsure: AccessGap[] } {
  const made = new Set([live, project].flatMap(({ blueprint }) => [...blueprint.objects.map(object => object.source), ...(blueprint.domains ?? []).map(domain => domain.namespace)])), arabic = new Map<string, string>()
  const beyond = <T>(left: readonly T[], right: readonly T[], same: (a: T, b: T) => boolean) => left.filter(item => !right.some(other => same(item, other)))
  const titles = (pages: OpenPage[]) => pages.map(({ type, title }) => {
    const said = sourceLabels(modules, type)
    if (Object.hasOwn(said, title)) arabic.set(title, said[title]!)
    return title
  })
  const before = rightsTable(live.artifacts), after = rightsTable(project.artifacts), labels = [project, live].map(({ blueprint }) => roleLabels(blueprint))
  let names: ReturnType<typeof rightNames> | undefined
  const unsure = new Map<string, AccessGap>()
  const doubt = (kind: AccessGap["kind"], id = "") => {
    const [name = "", ...places] = (labels.flatMap(map => map.get(id) ?? [])[0] ?? spaced(id)).split(" · ")
    unsure.set(kind + id, { kind, role: places.length ? name + " (" + places.join(", ") + ")" : name })
  }
  const pages = people.flatMap(({ id, name }): PageChange[] => {
    const had = live.roles(id), has = project.roles(id), moved = !isDeepStrictEqual(assignedRoles(live.blueprint, id), assignedRoles(project.blueprint, id))
    const same = (left: string, right: string) => left === right, given = beyond(has, had, same), taken = beyond(had, has, same)
    for (const role of [...given, ...taken]) if (before.unclear.has(role) || after.unclear.has(role)) doubt("role", role)
    for (const role of given) if (!after.named.has(role)) doubt("empty", role)
    if (moved && (before.open || after.open)) doubt("all")
    const old = rightsOf(before, had), now = rightsOf(after, has)
    if (!moved && isDeepStrictEqual(old, now)) return []
    const wasOpen = live.pages(had).filter(page => !made.has(page.type.split(".")[0]!)), isOpen = project.pages(has).filter(page => !made.has(page.type.split(".")[0]!))
    const gains = beyond(isOpen, wasOpen, (a, b) => a.type === b.type), losses = beyond(wasOpen, isOpen, (a, b) => a.type === b.type)
    names ??= rightNames([after, before], own)
    const rights = rightChanges(old, now, names), unseen = (pages: OpenPage[]) => (right: { kind: string; type: string }) => right.kind !== "read" || !pages.some(page => page.type === right.type)
    const change = { gains: rights.gains.filter(unseen(gains)), losses: rights.losses.filter(unseen(losses)) }
    return moved || gains.length || losses.length || change.gains.length || change.losses.length
      ? [{ id, person: name, self: id === actor, gains: titles(gains), losses: titles(losses), arabic: Object.fromEntries(arabic), rights: change }] : []
  })
  return { pages, unsure: [...unsure.values()] }
}

function waitingFor(model: ReturnType<typeof projectModel>, type: string) {
  const gates = model.actions.flatMap(action => action.bindings.filter(binding => binding.mode !== "produce" && binding.objectType === type).flatMap(binding => {
    const needs = action.needs.filter(need => need.binding === binding.name && !need.other)
    return needs.length ? [needs] : []
  }))
  return gates.length ? (row: CellRow) => gates.some(needs => needs.every(need => (row.values[need.property] === need.value) !== need.not)) : undefined
}

export async function ruleEffects(live: Blueprint, project: Blueprint, modules: readonly SourceModule[], artifacts: string, people: Person[], readers: StoryReaders, pageOf: (type: string) => string = () => ""): Promise<CheckedEffect[]> {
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
    if (pair && readers.closed.type(source)) { effects.push({ ...base, past: null, problem: "", blocked, waiting: null, hits: [] }); continue }
    const open = waitingFor(model, type), waiting = { fits: [] as string[], refused: [] as string[], freed: [] as string[] }
    const hits: string[] = [], ids: [string, string][] = []
    const watch: Watch = (row, refused, change) => {
      const id = String(row.values.reference ?? row.id)
      if (refused) hits.push(id)
      ids.push([id, row.id])
      if (!open?.(row)) return
      if (refused) waiting.refused.push(id)
      else waiting.fits.push(id)
      if (change === "freed") waiting.freed.push(id)
    }
    try {
      const past: PastReport = pair ? await tryPast(pair.now, pair.live, await readers.pastOf(source), "", app, () => [], watch)
        : await tryPastRecords(designFor(record!, record!.name, "Company", app), people, await readers.past(source), "", () => [], watch)
      effects.push({ ...base, past: { ...past, records: [] }, problem: "", blocked, waiting: open ? waiting : null, hits, ...(past.place !== "test" && pageOf(type) ? { records: { page: pageOf(type), ids } } : {}) })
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
    const old = before[index], { app, object, arabic } = effect
    const base = { app, object, ...(arabic ? { arabic } : {}), refused: [], accepted: [], waiting: [], settled: [] }
    if (!old) return [base]
    const held = effect.waiting?.refused ?? [], earlier = old.waiting?.refused ?? []
    const refused = beyond(effect.hits, old.hits), accepted = beyond(old.hits, effect.hits)
    const waiting = beyond(held, earlier, refused), settled = beyond(earlier, held, accepted)
    const listed = refused.length + accepted.length + waiting.length + settled.length
    if (listed && !effect.past?.skipped && !old.past?.skipped) return [{ ...base, refused, accepted, waiting, settled }]
    return listed || !isDeepStrictEqual(told(effect), told(old)) ? [base] : []
  })
  return found.length || !rest ? found : [{ app: "", object: "", refused: [], accepted: [], waiting: [], settled: [] }]
}
