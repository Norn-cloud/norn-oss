import type { AppDesign, AppRule, Comparison, RecordModel } from "../exact/blueprint.ts"
import { modelNamespace } from "../exact/blueprint.ts"
import { checkModel, enforcedRules } from "../exact/record-model.ts"
import { rowApplies, ruleRow, type PastRecord, type PastReport, type RuleRow } from "../exact/rule-table.ts"
import type { CellRow } from "../exact/work-items.ts"
import type { Person } from "./studio-project.ts"
import { observePast, type PastTrial } from "./studio-trace.ts"

export type PastSource = { place: "test" | "published"; person: string; rows: CellRow[]; events: CellRow[]; model: RecordModel }
export type ReadPast = (source: string) => Promise<PastSource>

const workload = 6000
const listed = 50
const nobody = "nobody"
const blank = { text: "-", int: "1", bool: "false", date: "2026-01-15" }

function comparable(app: AppDesign, rules: AppRule[]): AppDesign | undefined {
  const same = { ...app, model: { ...app.model, rules } }
  try { checkModel(same) } catch { return undefined }
  return same
}

type Step = { actor: string; updater: string }

function history(events: CellRow[]) {
  const steps = new Map<string, Map<string, Step>>()
  const order = [...events].sort((left, right) => Number(left.values.revision) - Number(right.values.revision))
  const last = new Map<string, string>()
  for (const { values } of order) {
    const record = String(values.record_ref), actor = String(values.actor_id)
    const own = steps.get(record) ?? new Map<string, Step>()
    own.set(String(values.step_key), { actor, updater: last.get(record) ?? actor })
    steps.set(record, own)
    last.set(record, actor)
  }
  return steps
}

export async function tryPastRecords(app: AppDesign, people: Person[], source: PastSource, stamp: string, fill: (action: string, values: Record<string, string>, who: Record<string, string>) => string[]): Promise<PastReport> {
  const rows = enforcedRules(app.model).map(ruleRow), earlier = comparable(app, enforcedRules(source.model))
  const before = earlier?.model.rules.map(ruleRow) ?? [], every = [...rows, ...before]
  const actions = ["create", "edit", ...app.model.steps.map(step => step.key)].filter(action => every.some(row => rowApplies(row, action)))
  const tests: Comparison[] = [...every.flatMap(row => row.parts.map(part => part as unknown as Comparison)), ...app.model.steps.filter(step => actions.includes(step.key)).flatMap(step => step.when ?? [])]
  const read = new Set(tests.map(test => test.field))
  const known = source.rows.map(row => {
    const values: Record<string, string> = {}
    for (const field of app.model.fields) {
      const value = row.values[field.key]
      const kind = field.kind === "int" ? "number" : field.kind === "bool" ? "boolean" : "string"
      if (typeof value === kind) values[field.key] = String(value)
      else if (read.has(field.key)) return undefined
      else values[field.key] = blank[field.kind]
    }
    return { row, values }
  }).filter(item => item !== undefined)
  const newest = known.sort((left, right) => String(right.row.values.updated_at).localeCompare(String(left.row.values.updated_at)))
  const records = newest.slice(0, Math.floor(workload / Math.max(1, actions.length * 2)))
  const steps = history(source.events)
  const alias = new Map<string, string>()
  const masked = (id: string) => {
    const name = alias.get(id) ?? "person-" + (alias.size + 1)
    alias.set(id, name)
    return name
  }
  const past = (record: CellRow, action: string) => steps.get(String(record.values.reference))?.get(action)
  const trials = records.flatMap(({ row, values }) => actions.map((action): PastTrial => {
    const done = past(row, action), creator = masked(String(row.values.created_by))
    return { action, values, creator, actor: action === "create" ? creator : done ? masked(done.actor) : nobody, updater: done ? masked(done.updater) : masked(String(row.values.updated_by)) }
  }))
  const unchanged = JSON.stringify(rows) === JSON.stringify(before)
  const [codes, live] = await Promise.all([observePast(app, trials), earlier && !unchanged ? observePast(earlier, trials) : undefined])
  const prefix = modelNamespace(app) + "."
  const stops = (found: (string | undefined)[], known: RuleRow[], index: number) => actions.map((_, at) => {
    const code = found[index * actions.length + at] ?? "", key = code.startsWith(prefix) ? code.slice(prefix.length) : ""
    return known.some(row => row.key === key) ? key : ""
  })
  const factsOf = (rule: RuleRow, values: Record<string, string>) => app.model.fields.filter(field => rule.parts.some(part => part.field === field.key)).map(field => ({ field: field.key, value: values[field.key]! }))
  const person = (id: string) => people.find(item => item.id === id.replace(/^user:/, ""))
  const name = (id: string) => person(id)?.name ?? id.replace(/^user:/, "")
  const counts = new Map(rows.map(row => [row.key, { key: row.key, refused: 0, checked: 0, waiting: 0, elsewhere: 0 }]))
  const shown: PastRecord[] = []
  let refused = 0, placed = 0, added = 0, freed = 0
  for (const [index, { row, values }] of records.entries()) {
    const answers = actions.map((action, at) => ({ action, code: codes[index * actions.length + at], done: past(row, action) }))
    if (answers.some((answer, at) => answer.code === undefined || (live && live[index * actions.length + at] === undefined))) continue
    placed++
    const stopped = stops(codes, rows, index), published = live ? stops(live, before, index) : earlier ? stopped : []
    const now = stopped.some(Boolean), then = published.some(Boolean), change = earlier && now && !then ? "added" : ""
    const who = Object.fromEntries([["create", String(row.values.created_by)], ...[...steps.get(String(row.values.reference)) ?? []].map(([action, step]) => [action, step.actor] as const)].map(([action, id]) => [action!, person(id!)?.id ?? ""]))
    const named = { id: String(row.values.reference), title: String(row.values.label ?? row.values.reference) }
    if (change) added++
    if (now) refused++
    let first = true
    for (const rule of rows) {
      const own = answers.map((answer, at) => ({ ...answer, stop: stopped[at]! })).filter(answer => rowApplies(rule, answer.action))
      const count = counts.get(rule.key)!, reached = own.filter(answer => !answer.code || answer.stop), hit = own.find(answer => answer.stop === rule.key)
      if (!reached.length) count.elsewhere++
      else if (rule.person && !reached.some(answer => answer.done)) count.waiting++
      else count.checked++
      if (!hit) continue
      count.refused++
      shown.push({ ...named, row: rule.key, action: hit.action, first, change, person: rule.person && hit.done ? name(hit.done.actor) : "", facts: factsOf(rule, values), values: fill(hit.action, values, who) })
      first = false
    }
    if (now || !then) continue
    freed++
    const at = published.findIndex(Boolean), rule = before.find(item => item.key === published[at])!
    shown.push({ ...named, row: "", action: actions[at]!, first: true, change: "freed", person: "", facts: factsOf(rule, values), values: fill(actions[at]!, values, who) })
  }
  shown.sort((left, right) => Number(right.change !== "") - Number(left.change !== ""))
  const kept = new Map<string, number>()
  return {
    stamp, app: app.id, place: source.place, person: source.person, compared: !!earlier, added, freed, checked: placed, missing: source.rows.length - known.length + records.length - placed, skipped: known.length - records.length, refused,
    rows: [...counts.values()],
    records: shown.filter(record => {
      const count = (kept.get(record.row) ?? 0) + 1
      kept.set(record.row, count)
      return count <= listed
    }),
  }
}
