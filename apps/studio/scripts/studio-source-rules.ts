import type { SourceRule, SourceTest } from "../exact/studio-schema.ts"
import { amountText, atScale, exactValue, numeric, type Measure } from "../exact/formula.ts"
import { isRecordDate } from "../exact/record-model.ts"
import { checkedPart, reviewRows, rowApplies, ruleBench, ruleMessage, usedMeasures, type PastRecord, type PastReport, type RuleExample, type RuleRow } from "../exact/rule-table.ts"
import type { CellRow } from "../exact/work-items.ts"
import type { SourceModule } from "./source-modules.ts"
import { followLimit } from "../exact/rule-message.ts"
import { applySourceRules, conditionSource, editedRow, readSourceRules, rowTest, sameTest, type SourceObject, type SourceRow } from "./source-rules.ts"
import { choice, fieldValue, stableKey, yesNo, type Context, type Form, type Values } from "./studio-form.ts"
import { spokenMessage } from "./studio-form-errors.ts"
import { casesOf, inBackground, observeRules, onceEach, type Bench, type RuleProbe } from "./studio-trace.ts"
import { told } from "./studio-told.ts"

export type SourcePast = { place: "test" | "published"; person: string; rows: CellRow[]; broken: number; bench?: Bench }
export type SourceTable = { object: string; modules: readonly SourceModule[]; waiting: readonly SourceModule[]; live: readonly SourceRule[]; readPast: (type: string) => Promise<SourcePast>; hides: (action: string) => boolean; bench?: Bench }

const listed = 50
const workload = 3000

export const sourceApp = (id: string) => "object/" + id.replace(".", "-")
export const sourceObject = (app: string) => /^object\/([a-z][a-z0-9_]*)-([A-Z][A-Za-z0-9_]*)$/.exec(app)?.slice(1).join(".") ?? ""

const asked = (object: SourceObject) => object.fields.filter(field => !field.formula)
const inForce = (rows: readonly RuleRow[]) => rows.filter(row => !row.off)
const tested = (row: RuleRow) => ({ ...rowTest(row), label: row.label })

export function probeOf(object: SourceObject, rows: readonly RuleRow[]) {
  const active = inForce(rows), groups = new Map<string, { id: string; rows: RuleRow[]; actions: string[] }>()
  for (const action of object.actions) {
    const own = active.filter(row => rowApplies(row, action.id)), same = own.map(row => row.key).join("\u0001")
    if (!own.length) continue
    const group = groups.get(same) ?? { id: "check_" + groups.size, rows: own, actions: [] }
    group.actions.push(action.id)
    groups.set(same, group)
  }
  const list = [...groups.values()], code = (row: RuleRow) => "r" + active.indexOf(row)
  const probe: RuleProbe = { fields: asked(object), actions: list.map(group => ({ id: group.id, rules: group.rows.map(row => ({ code: code(row), condition: conditionSource(rowTest(row), object.fields, key => "ctx.input." + key) })) })) }
  return { probe, groups: list, keyOf: (answer: string) => active.find(row => "probe." + code(row) === answer)?.key ?? "" }
}

function savedText(field: Measure, value: unknown): string | undefined {
  if (field.kind === "bool") return typeof value === "boolean" ? String(value) : undefined
  if (field.kind === "date") return typeof value === "string" && isRecordDate(value) ? value : undefined
  if (field.kind === "text") return typeof value === "string" && !/[\x00-\x1f\x7f]/.test(value) ? value : undefined
  const exact = exactValue(value), units = exact && atScale(exact, field.scale), low = exactValue(field.lo), high = exactValue(field.hi)
  if (!exact || units === undefined || (field.kind === "int" && typeof value !== "number") || (low && units < atScale(low, field.scale)!) || (high && units > atScale(high, field.scale)!)) return undefined
  return String(value)
}

export async function tryPast(object: SourceObject, live: SourceObject, source: SourcePast, stamp: string, app: string, fill: (action: string, values: Record<string, string>) => string[], watch?: (row: CellRow, refused: boolean, change: string) => void): Promise<PastReport> {
  const fields = asked(object), rows = object.rows, now = probeOf(object, rows), then = probeOf(live, live.rows), bench = ruleBench(object.fields)
  let missing = 0, broken = source.broken
  const known = source.rows.flatMap(row => {
    const values: Record<string, string> = {}
    for (const field of fields) {
      const value = row.values[field.key], saved = savedText(field, value)
      if (saved === undefined) {
        if (value === undefined || value === null) missing++
        else broken++
        return []
      }
      values[field.key] = saved
    }
    return [{ row, values }]
  }).sort((left, right) => String(right.row.values.updated_at).localeCompare(String(left.row.values.updated_at)))
  const records = known.slice(0, Math.floor(workload / Math.max(1, now.groups.length + then.groups.length)))
  const same = JSON.stringify(inForce(rows).map(tested)) === JSON.stringify(inForce(live.rows).map(tested))
  const sides = await Promise.all((same ? [now] : [now, then]).map(async ({ probe, groups, keyOf }) => {
    const { read, same: caseOf } = casesOf(groups.flatMap(group => group.rows).flatMap(row => row.parts), object.fields)
    const known: RuleProbe = { fields: now.probe.fields.filter(field => read.includes(field.key)), actions: probe.actions }
    const codes = await onceEach(records.flatMap(({ values }) => groups.map(group => ({ action: group.id, values }))), ({ action, values }) => action + caseOf(values), trials => observeRules(known, trials, source.bench))
    return records.map((_, index) => groups.map((group, at) => {
      const code = codes[index * groups.length + at]
      return { group, code, key: code ? keyOf(code) : "" }
    }))
  }))
  const said = records.map((_, index) => sides.flatMap(side => side[index]!))
  const counts = new Map(inForce(rows).map(row => [row.key, { key: row.key, refused: 0, checked: 0, waiting: 0, elsewhere: 0 }]))
  const shown: PastRecord[] = []
  let refused = 0, checked = 0, added = 0, freed = 0
  for (const [index, { row, values }] of records.entries()) {
    const own = said[index]!.slice(0, now.groups.length), old = same ? own : said[index]!.slice(now.groups.length)
    if ([...own, ...old].some(answer => answer.code === undefined)) continue
    checked++
    const hits = own.filter(answer => answer.key), gone = old.filter(answer => answer.key)
    const change = hits.length && !gone.length ? "added" : ""
    const named = { id: String(row.values.reference ?? row.id), title: String(row.values.label ?? row.values.reference ?? row.id) }
    const facts = (rule: RuleRow) => usedMeasures([rule]).map(key => ({ field: key, value: String(bench.read(Object.fromEntries(fields.map(field => [field.key, field.kind === "int" ? Number(values[field.key]) : field.kind === "bool" ? values[field.key] === "true" : values[field.key]!])), key) ?? "") }))
    watch?.(row, !!hits.length, change || (gone.length && !hits.length ? "freed" : ""))
    if (hits.length) refused++
    if (change) added++
    let first = true
    for (const rule of inForce(rows)) {
      const count = counts.get(rule.key)!, mine = own.filter(answer => answer.group.rows.includes(rule)), hit = mine.find(answer => answer.key === rule.key)
      const at = (key: string) => inForce(rows).findIndex(item => item.key === key)
      if (mine.some(answer => !answer.key || at(answer.key) >= at(rule.key))) count.checked++
      else count.elsewhere++
      if (!hit) continue
      count.refused++
      shown.push({ ...named, row: rule.key, action: hit.group.actions[0]!, first, change, person: "", facts: facts(rule), values: fill(hit.group.actions[0]!, values) })
      first = false
    }
    if (hits.length || !gone.length) continue
    freed++
    shown.push({ ...named, row: "", action: gone[0]!.group.actions[0]!, first: true, change: "freed", person: "", facts: facts(live.rows.find(item => item.key === gone[0]!.key)!), values: fill(gone[0]!.group.actions[0]!, values) })
  }
  shown.sort((left, right) => Number(right.change !== "") - Number(left.change !== ""))
  const kept = new Map<string, number>()
  return {
    stamp, app, place: source.place, person: source.person, compared: true, added, freed, checked, missing, broken, silent: records.length - checked, skipped: known.length - records.length, refused, rows: [...counts.values()],
    records: shown.filter(record => {
      const count = (kept.get(record.row) ?? 0) + 1
      kept.set(record.row, count)
      return count <= listed
    }),
  }
}

const typedText = (field: Measure, value: string) => numeric(field.kind) ? amountText({ kind: field.kind, scale: field.scale, currency: "" }, value) : value
const samples: Record<Measure["kind"], string> = { text: "Sample", int: "1", bool: "false", date: "2026-01-15", money: "1", decimal: "1" }

export function sourceRuleTable(f: Form, { project, people, editor }: Context, { object: id, modules, waiting, live, readPast, hides, bench: place }: SourceTable) {
  const own = project.sourceRules ?? []
  const object = readSourceRules(modules, own).find(item => item.id === id), published = readSourceRules(modules, live).find(item => item.id === id)
  if (!object || !published) throw Error(told("The source of this object is not installed in this workspace.",{}))
  const later = waiting.length ? readSourceRules(waiting, own).find(item => item.id === id) : undefined
  const editOf = (key: string) => own.find(edit => edit.object === id && edit.key === key)
  const offered = new Map<string, SourceTest | null>()
  for (const row of later ? object.rows : []) {
    const next = later!.rows.find(entry => entry.key === row.key)
    if (!editOf(row.key)?.source || row.clash || !next) continue
    offered.set(row.key, next.source)
    if (next.clash) Object.assign(row, { clash: true, source: next.source })
  }
  const sourceOf = (row: SourceRow) => offered.has(row.key) ? offered.get(row.key) : row.source
  const { rows, fields } = object, actions = object.actions.map(action => choice(action.id, action.label)), inputsOf = asked(object)
  const item = rows.find(row => row.key === f.panel.item)?.key ?? ""
  f.list("Rules", "", "Rules", rows.map(row => ({ id: row.key, label: row.label, detail: "", tag: "" })))
  f.panel.item = item
  f.heading("Rules")
  for (const key of ["row", "column", "part", "operator", "value", "other"]) f.field("edit." + key, key)
  f.field("edit.label", "Refusal message")
  f.field("edit.arabic", "Refusal message in Arabic")
  const checkable = object.actions.filter(action => rows.some(row => rowApplies(row, action.id))).map(action => action.id)
  const report = reviewRows(rows, fields, checkable), allowed = Object.values(report.passed)[0]?.record ?? {}
  const chosen = rows.find(row => row.key === item)?.on.split("+")[0] ?? actions[0]?.id ?? ""
  f.field("try.action", "Action", chosen, actions)
  for (const field of inputsOf) {
    if (field.kind === "bool") f.select("try.value." + field.key, field.label, yesNo.map(({ id, label }) => choice(id === "yes" ? "true" : "false", label)), String(allowed[field.key] ?? "false"))
    else if (field.values?.length) f.select("try.value." + field.key, field.label, field.values.map(({ id, label }) => choice(id, label)), String(allowed[field.key] ?? field.values[0]!.id))
    else f.field("try.value." + field.key, field.label, typedText(field, String(allowed[field.key] ?? samples[field.kind])))
  }
  const inputs = (changes: Record<string, string>) => f.panel.fields.map(field => changes[field.key] ?? field.value)
  const fill = (action: string, values: Record<string, string>) => inputs({ "try.action": action, ...Object.fromEntries(Object.entries(values).map(([key, value]) => {
    const field = inputsOf.find(item => item.key === key)
    return ["try.value." + key, field ? typedText(field, value) : value]
  })) })
  const sample = (example: RuleExample | undefined) => example ? fill(example.action, Object.fromEntries(Object.entries(example.record).map(([key, value]) => [key, String(value)]))) : []
  const bench = ruleBench(fields), partsOf = (test: SourceTest | undefined | null) => test ? editedRow({ object: id, key: "", label: "", by: "", at: "", ...test }).parts : []
  const written = [...rows, ...rows.map(row => ({ ...row, parts: [...partsOf(sourceOf(row)), ...partsOf(editOf(row.key)?.source)] }))]
  f.panel.sheet = {
    rows: rows.map(({ source: _, edited: __, clash: ___, sourceLabel: ____, sourceArabic: _____, arabic: ______, ...row }) => row), messages: rows.map(ruleMessage), fields: inputsOf, actions: [...[...new Set(rows.map(row => row.on))].filter(on => on.includes("+")).map(on => choice(on, on.split("+").map(id => actions.find(action => action.id === id)?.label ?? id).join(", "))), ...actions], source: true, locked: object.locked.map(({ ids, ...item }, index) => ids.some(hides) ? { ...item, key: "closed_" + index, label: told("A check on records your roles don’t open", {}) } : item), unruled: object.unruled, measures: [...new Set([...fields.map(field => field.key), ...usedMeasures(written)])].map(bench.measure),
    paths: actions.map(action => ({ action: action.id, steps: [action.id] })), complete: report.complete, findings: report.findings, blocked: report.blocked,
    samples: rows.map(row => ({ row: row.key, refused: sample(report.refused[row.key]), passed: sample(report.passed[row.key]) })), saved: [],
    origins: rows.map(row => {
      const edit = editOf(row.key)
      return { row: row.key, state: row.clash ? "clash" : !edit ? "source" : edit.source ? "changed" : "added", person: edit ? people.find(person => person.id === edit.by)?.name ?? "Former member" : "", at: edit?.at ?? "",
        source: partsOf(sourceOf(row)), before: partsOf(edit?.before) }
    }),
  }

  const target = (v: Values) => {
    const row = rows.find(entry => entry.key === v["edit.row"])
    if (!row) throw Error("This rule is no longer in the draft. Reload the table.")
    return row
  }
  const store = (edits: SourceRule[]) => {
    const place = (edit: SourceRule) => (live.findIndex(entry => entry.object === edit.object && entry.key === edit.key) + 1) || live.length + 1
    if (edits.length) project.sourceRules = edits.toSorted((left, right) => place(left) - place(right))
    else delete project.sourceRules
  }
  const others = (key: string) => own.filter(edit => edit.object !== id || edit.key !== key)
  const save = (row: RuleRow, source: SourceTest | null, message = "") => {
    const test = rowTest(row), next = editOf(row.key)?.next, before = published.rows.find(entry => entry.key === row.key)
    const first = readSourceRules(modules).find(entry => entry.id === id)?.rows.find(entry => entry.key === row.key)
    const said = first?.label === row.label && (first.arabic ?? "") === (row.arabic ?? ""), untouched = source && sameTest(test, source) && said
    if (!untouched) {
      const edit: SourceRule = { object: id, key: row.key, label: row.label, ...(said ? {} : { arabic: row.arabic ?? "" }), ...test, ...(source ? { source } : {}), ...(source && next && !sameTest(next, source) ? { next } : {}), ...(before ? { before: rowTest(before) } : {}), by: editor.id, at: new Date().toISOString() }
      applySourceRules(modules, [...others(row.key).filter(entry => entry.object === id && !rows.find(item => item.key === entry.key)?.clash), edit])
      const standing = live.find(entry => entry.object === id && entry.key === row.key)
      const alike = standing && !standing.next && sameTest(standing, edit) && standing.label === edit.label && (standing.source && source ? sameTest(standing.source, source) : !standing.source && !source)
      store([...others(row.key), alike ? standing : edit])
    } else store(others(row.key))
    return { message }
  }
  const change = (v: Values, next: (row: SourceRow) => RuleRow) => {
    const row = target(v)
    if (row.clash) throw Error("The source has changed this rule. Choose which one to keep first.")
    return save(next(structuredClone(row)), row.source)
  }
  const condition = (v: Values) => checkedPart(fields, { field: fieldValue(v, "edit.column"), operator: fieldValue(v, "edit.operator"), value: fieldValue(v, "edit.value"), other: v["edit.other"] === "true" })
  f.action("cell", "Save condition", v => change(v, row => {
    const part = condition(v), known = row.parts.findIndex(entry => entry.id === v["edit.part"])
    if (known < 0) row.parts.push({ id: "new", need: true, ...part })
    else row.parts[known] = { ...row.parts[known]!, ...part }
    return followLimit(target(v), row, fields)
  }))
  f.action("clear", "Remove condition", v => change(v, row => ({ ...row, parts: row.parts.filter(part => part.id !== v["edit.part"]) })), "quiet")
  f.action("set", "Save", v => change(v, row => {
    const value = fieldValue(v, "edit.value")
    switch (v["edit.column"]) {
      case "on": return { ...row, on: value }
      case "live": return { ...row, off: value !== "true" }
      case "either": return { ...row, either: value === "yes" }
      case "label":
        return { ...row, ...spokenMessage(fieldValue(v, "edit.label"), fieldValue(v, "edit.arabic")) }
      default: throw Error("Reload the table before changing this cell.")
    }
  }))
  f.action("add", "Add rule", v => {
    const { label, arabic } = spokenMessage(fieldValue(v, "edit.label"), fieldValue(v, "edit.arabic")), on = fieldValue(v, "edit.row"), base = stableKey(label)
    if (!on.split("+").every(action => actions.some(entry => entry.id === action))) throw Error("Choose when this rule applies.")
    const taken = new Set([...rows, ...object.locked].map(entry => entry.key))
    let key = base
    for (let next = 2; taken.has(key); next++) key = base.slice(0, 21) + "_" + next
    return { item: key, ...save({ key, label, arabic, on, person: "", either: false, off: false, parts: [{ id: "new", need: true, ...condition(v) }] }, null) }
  })
  f.action("restore", "Go back to the original rule", v => {
    const row = target(v)
    store(others(row.key))
    return { item: row.source ? row.key : "", message: "" }
  }, "quiet")
  f.action("hold", "Keep my change", v => {
    const row = target(v)
    const edit = editOf(row.key)
    if (!edit || !row.source) return save(row, row.source)
    store([...others(row.key), { ...edit, next: row.source, by: editor.id, at: new Date().toISOString() }])
    return { message: "" }
  }, "quiet")
  f.action("remove", "Remove rule", v => {
    const row = target(v)
    if (row.source) throw Error("This rule comes from the source. Turn it off instead.")
    store(others(row.key))
    return { item: "", message: "" }
  }, "danger")

  f.action("try", "Test", async v => {
    const action = fieldValue(v, "try.action")
    const values = Object.fromEntries(inputsOf.map(field => {
      const typed = fieldValue(v, "try.value." + field.key)
      if (numeric(field.kind)) return [field.key, checkedPart([field], { field: field.key, operator: "eq", value: typed || "0", other: false }).value]
      if (field.kind === "date" && !isRecordDate(typed)) throw Error("Choose a date for " + field.label + ".")
      return [field.key, typed]
    }))
    const { probe, groups, keyOf } = probeOf(object, rows), group = groups.find(entry => entry.actions.includes(action))
    const [code] = group ? await observeRules(probe, [{ action: group.id, values }], place) : [""]
    if (code === undefined) throw Error("The engine gave no answer for this record.")
    return { readOnly: true, message: "", outcome: code ? "refused" : "allowed", stopped: code ? keyOf(code) : "", observed: action }
  }, "quiet")
  if (inForce(published.rows).length) f.early = async () => tryPast(published, published, inBackground(await readPast(id)), "", f.panel.app, () => [])
  f.action("past", "Try on past records", async () => ({ readOnly: true, message: "", past: await tryPast(object, published, await readPast(id), f.panel.stamp, f.panel.app, fill) }), "quiet")
}
