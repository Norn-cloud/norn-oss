import type { AppDesign, AppField, AppRule, Comparison, RecordModel } from "../exact/blueprint.ts"
import { modelNamespace } from "../exact/blueprint.ts"
import { checkModel, enforcedRules, isRecordDate, isRecordInteger, recordTextFits, storedValue } from "../exact/record-model.ts"
import { rowApplies, ruleBench, ruleRow, typedRecord, usedMeasures, type PastRecord, type PastReport, type RuleRow } from "../exact/rule-table.ts"
import { compared, fieldMeasures } from "../exact/formula.ts"
import type { CellRow } from "../exact/work-items.ts"
import type { Person } from "./studio-project.ts"
import { controls } from "./studio-scenario.ts"
import { casesOf, inBackground, observePast, onceEach, type Bench, type PastTrial } from "./studio-trace.ts"

export type PastSource = { place: "test" | "published"; person: string; rows: CellRow[]; broken: number; events: CellRow[]; unclear: string[]; model: RecordModel; bench?: Bench }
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

function savedValue(field: AppField, value: unknown) {
  if (field.kind === "int") return typeof value === "number" && isRecordInteger(String(value)) ? String(value) : undefined
  if (field.kind === "bool") return typeof value === "boolean" ? String(value) : undefined
  if (field.kind === "date" && field.nullable && value === null) return ""
  if (typeof value !== "string") return undefined
  return (field.kind === "date" ? isRecordDate(value) : recordTextFits(value) && !controls.test(value)) ? value : undefined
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

export async function livePastRecords(app: AppDesign, people: Person[], read: () => Promise<PastSource>) {
  const source = inBackground(await read()), live = comparable(app, enforcedRules(source.model))
  if (live?.model.rules.length) await tryPastRecords(live, people, source, "", () => [])
}

export async function tryPastRecords(app: AppDesign, people: Person[], source: PastSource, stamp: string, fill: (action: string, values: Record<string, string>, who: Record<string, string>) => string[], watch?: (row: CellRow, refused: boolean, change: string) => void): Promise<PastReport> {
  const rows = enforcedRules(app.model).map(ruleRow), earlier = comparable(app, enforcedRules(source.model))
  const before = earlier?.model.rules.map(ruleRow) ?? [], every = [...rows, ...before]
  const actions = ["create", "edit", ...app.model.steps.map(step => step.key)].filter(action => every.some(row => rowApplies(row, action)))
  const gates: Comparison[] = app.model.steps.filter(step => actions.includes(step.key)).flatMap(step => step.when ?? [])
  const tests: Comparison[] = [...every.flatMap(row => row.parts.map(part => part as unknown as Comparison)), ...gates]
  const read = new Set(tests.flatMap(compared))
  const personal = every.some(row => row.person), unclear = new Set(source.unclear)
  const needed = ["reference", ...(personal ? ["created_by", "updated_by"] : [])]
  let missing = 0, broken = source.broken
  const known = source.rows.flatMap(row => {
    if (needed.some(key => row.values[key] === undefined || row.values[key] === null)) { missing++; return [] }
    if (needed.some(key => typeof row.values[key] !== "string") || (personal && (unclear.has("") || unclear.has(String(row.values.reference))))) { broken++; return [] }
    const values: Record<string, string> = {}
    for (const field of app.model.fields) {
      const value = storedValue(field, row.values[field.key]), saved = savedValue(field, value)
      if (saved === undefined && read.has(field.key)) {
        if (value === undefined || value === null) missing++
        else broken++
        return []
      }
      values[field.key] = saved ?? blank[field.kind]
    }
    return [{ row, values }]
  })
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
  const ask = (design: AppDesign, own: readonly RuleRow[]) => {
    const { same } = casesOf([...own.flatMap(row => row.parts.map(part => part as unknown as Comparison)), ...gates], fieldMeasures(app.model.fields)), named = own.some(row => row.person)
    const who = ({ actor, creator, updater }: PastTrial) => named ? [actor === creator, actor === updater, actor === nobody] : [actor === nobody]
    return onceEach(trials, trial => JSON.stringify([trial.action, who(trial), same(trial.values)]), distinct => observePast(design, distinct, source.bench))
  }
  const [codes, live] = await Promise.all([ask(app, rows), earlier && !unchanged ? ask(earlier, before) : undefined])
  const prefix = modelNamespace(app) + "."
  const stops = (found: (string | undefined)[], known: RuleRow[], index: number) => actions.map((_, at) => {
    const code = found[index * actions.length + at] ?? "", key = code.startsWith(prefix) ? code.slice(prefix.length) : ""
    return known.some(row => row.key === key) ? key : ""
  })
  const measures = fieldMeasures(app.model.fields), bench = ruleBench(measures)
  const factsOf = (rule: RuleRow, values: Record<string, string>) => usedMeasures([rule]).map(field => ({ field, value: String(bench.read(typedRecord(measures, values), field) ?? "") }))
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
    watch?.(row, now, change || (then && !now ? "freed" : ""))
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
    stamp, app: app.id, place: source.place, person: source.person, compared: !!earlier, added, freed, checked: placed, missing, broken, silent: records.length - placed, skipped: known.length - records.length, refused,
    rows: [...counts.values()],
    records: shown.filter(record => {
      const count = (kept.get(record.row) ?? 0) + 1
      kept.set(record.row, count)
      return count <= listed
    }),
  }
}
