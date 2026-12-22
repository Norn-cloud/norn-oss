import type { AppDesign, AppField, RecordFeed, RecordView } from "./blueprint.ts"
import type { CellRow, Fact, WorkItem, WorkList } from "./work-items.ts"
import { fieldParts } from "./record-fields.ts"
import { appComparison, checkModel, formatNumber, matchesRecord } from "./record-model.ts"

const keyPattern = /^[a-z][a-z0-9_]{0,23}$/
const controls = /[\x00-\x1f\x7f\u2028\u2029\u202a-\u202e\u2066-\u2069]/
const bytes = (value:string) => new TextEncoder().encode(value).length

export function checkViews(app: AppDesign): void {
  if (!app || app.kind !== "records") throw Error("Views are available for record apps.")
  checkModel(app)
  const views: unknown = app.views ?? []
  if (!Array.isArray(views) || views.length > 12) throw Error("Add no more than 12 saved views.")
  const fields:AppField[] = app.model.fields
  const fieldIndex = new Map(fields.map(field => [field.key,field]))
  const stages = new Set([app.model.initial,...app.model.steps.flatMap(step => [step.from,step.to])])
  const keys = new Set<string>(), labels = new Set<string>()
  for (const [index,raw] of views.entries()) {
    const path = `views[${index}]`
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) throw Error(`${path}: expected a saved view.`)
    const view = raw as Record<string,unknown>
    const expected = ["key","label","stage","combine","conditions"]
    if (Object.keys(view).length !== expected.length || expected.some(key => !Object.hasOwn(view,key)))
      throw Error(`${path}: expected a view key, label, stage, combination and conditions.`)
    if (typeof view.key !== "string" || !keyPattern.test(view.key)) throw Error(`${path}.key: use a lowercase key with letters, digits and underscores.`)
    if (keys.has(view.key)) throw Error(`${path}.key: this view key is already used.`)
    keys.add(view.key)
    if (typeof view.label !== "string" || !view.label.trim() || bytes(view.label) > 120 || controls.test(view.label))
      throw Error(`${path}.label: enter a readable label of up to 120 bytes.`)
    const folded = view.label.trim().toLowerCase()
    if (labels.has(folded)) throw Error(`${path}.label: give each view a distinct label.`)
    labels.add(folded)
    if (typeof view.stage !== "string" || (view.stage !== "" && !stages.has(view.stage))) throw Error(`${path}.stage: choose a stage in this workflow or all stages.`)
    if (view.combine !== "all" && view.combine !== "any") throw Error(`${path}.combine: choose all or any conditions.`)
    if (!Array.isArray(view.conditions) || view.conditions.length > 8)
      throw Error(`${path}.conditions: add no more than 8 conditions.`)
    const conditionKeys = new Set<string>()
    view.conditions.forEach((condition,index) => {
      appComparison(condition,`${path}.conditions[${index}]`,fieldIndex)
      const signature = JSON.stringify(condition)
      if (conditionKeys.has(signature)) throw Error(`${path}.conditions: remove duplicate conditions.`)
      conditionKeys.add(signature)
    })
  }
}

function matches(view:RecordView, fields:AppField[], row:CellRow) {
  if (view.stage && row.values.stage !== view.stage) return false
  if (!view.conditions.length) return true
  const tests = view.conditions.map(condition => matchesRecord(fields,row.values,condition))
  return view.combine === "all" ? tests.every(Boolean) : tests.some(Boolean)
}

export function sourceSelection(source:AppDesign, feed:RecordFeed, list:WorkList, existing?:CellRow[]) {
  const view=feed.view ? source.views?.find(v=>v.key===feed.view) : undefined
  if (source.kind !== "records" || source.id !== feed.app || (feed.view && !view)) throw Error("Missing record source")
  if (!list.records || list.records.some(row => row.revealable?.length || row.id !== row.values.reference ||
      !Object.hasOwn(row.values,"stage") || source.model.fields.some(field => fieldParts(field).some(part => !part.optional && !Object.hasOwn(row.values,part.name)))))
    throw Error("Incomplete record source")
  const visible = new Set(list.rows.map(row=>row.id))
  const candidates=list.records.filter(row=>visible.has(row.id))
  if (visible.size!==candidates.length || new Set(candidates.map(row=>row.id)).size!==visible.size)
    throw Error("Incomplete record selection")
  const rows=view ? candidates.filter(row=>matches(view,source.model.fields,row)) : candidates
  if (!existing) return rows
  if (!feed.inbox || !feed.view || existing.some(row => row.id !== row.values.reference)) throw Error("Unavailable handoff")
  const known = new Set(existing.map(row => row.id))
  return rows.filter(row => !known.has(row.id))
}

export function viewMetrics(app:AppDesign, items:WorkItem[], rows:CellRow[]):(Fact & {id:string})[] {
  checkViews(app)
  if (items.length > 12_000 || rows.length > 12_000) throw Error("The saved view result exceeds the record limit.")
  const visible = new Map(rows.map(row => [row.id,row]))
  if (visible.size !== rows.length) throw Error("The saved view source contains duplicate records.")
  const itemIndex = new Map(items.map(item => [item.id,item]))
  if (itemIndex.size !== items.length) throw Error("The saved view queue contains duplicate records.")
  const joined = items.map(item => {
    const row = visible.get(item.id)
    if (!row) throw Error("Incomplete saved view selection.")
    return {item,row}
  })
  for (const item of items) {
    for (const key of Object.keys(item.contributions)) if (key.startsWith("view:")) delete item.contributions[key]
  }
  const views = app.views ?? []
  const totals = new Map(views.map(view => [view.key,0]))
  for (const {item,row} of joined) {
    for (const view of views) if (matches(view,app.model.fields,row)) {
      totals.set(view.key,totals.get(view.key)!+1)
      item.contributions = {...item.contributions,["view:"+view.key]:""}
    }
  }
  return views.map(view => ({id:"view:"+view.key,label:view.label,value:formatNumber(totals.get(view.key) ?? 0)}))
}
