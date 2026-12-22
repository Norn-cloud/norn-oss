import type { AppDesign, AppField, PageBlock } from "./blueprint.ts"
import { amountOf, storedValue } from "./record-fields.ts"
import { money } from "./work-items.ts"
import { displayValue, formatBoolean, formatNumber, stageLabel } from "./record-model.ts"

export type BlockValue = { id: string; kind: string; label: string; value: string; detail: string }
export type BlockRow = { id: string; values: Record<string, unknown> }

export const canTotal = (field: AppField | undefined) => field?.kind === "int" || field?.kind === "money"
const control = /[\x00-\x1f\x7f\u202a-\u202e\u2066-\u2069]/
const stages = (app: AppDesign) => [...new Set([app.model.initial, ...app.model.steps.flatMap(step => [step.from, step.to])])]
const clean = (value: string, limit: number) => value.length <= limit && !control.test(value)

export function checkBlocks(app: AppDesign): void {
  const blocks = app.blocks ?? []
  if (!Array.isArray(blocks) || blocks.length > 16) throw Error("Add no more than 16 page blocks.")
  const keys = new Set<string>()
  const fields = new Map(app.model.fields.map(field => [field.key, field]))
  const availableStages = new Set(stages(app))
  for (const [index, raw] of blocks.entries()) {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) throw Error(`Block ${index + 1} is invalid.`)
    const block = raw as PageBlock
    if (Object.keys(raw).sort().join() !== "field,key,kind,label,stage,text") throw Error(`Block ${index + 1} has unsupported data.`)
    if (!/^[a-z][a-z0-9_]{0,23}$/.test(block.key) || keys.has(block.key))
      throw Error(`Block ${index + 1} needs a unique lowercase key.`)
    keys.add(block.key)
    if (!( ["instruction", "field", "total", "count", "list"] as string[]).includes(block.kind))
      throw Error(`Block ${block.key} has an unsupported type.`)
    if (typeof block.label !== "string" || !block.label.trim() || !clean(block.label, 80))
      throw Error(`Block ${block.key} needs a short label.`)
    if (typeof block.text !== "string" || !clean(block.text, 240)) throw Error(`Block ${block.key} has invalid text.`)
    if (typeof block.field !== "string" ||
        (block.kind === "count" ? block.field !== "" && !fields.has(block.field) :
          block.kind !== "instruction" && !fields.has(block.field)))
      throw Error(`Choose a field for block ${block.label}.`)
    if (block.kind === "total" && !canTotal(fields.get(block.field)))
      throw Error(`Totals require a whole number or money field.`)
    if (typeof block.stage !== "string" || (block.stage !== "" && !availableStages.has(block.stage)))
      throw Error(`Choose a stage from this app for block ${block.label}.`)
  }
}

function display(value: unknown, field: AppField | undefined): string {
  if (typeof value === "string") return clean(value, 512) ? (field && displayValue(field, value)) || value : "Unavailable"
  if (typeof value === "number" && Number.isSafeInteger(value)) return formatNumber(value)
  if (typeof value === "boolean") return formatBoolean(value)
  return "—"
}

const read = (row: BlockRow, field: AppField | undefined, key: string) => field ? storedValue(field, row.values) : row.values[key]

function moneyTotals(field: AppField, rows: BlockRow[]): string | undefined {
  const totals = new Map<string, bigint>()
  for (const row of rows) {
    const value = storedValue(field, row.values), amount = amountOf(field, value)
    if (value && !amount) return undefined
    if (amount) totals.set(amount.currency, (totals.get(amount.currency) ?? 0n) + amount.minor)
  }
  return [...totals].sort(([left], [right]) => left < right ? -1 : 1).map(([currency, minor]) => money(minor, currency)).join(" · ") || "—"
}

const listLimit = 25
const plural = (count: number, noun: string) => formatNumber(count) + " " + noun + (count === 1 ? "" : "s")

export function recordBlocks(app: AppDesign, rows: BlockRow[], incomplete: boolean, selected: string): BlockValue[] {
  checkBlocks(app)
  if (!Array.isArray(rows) || rows.length > 12000 || typeof incomplete !== "boolean" || typeof selected !== "string" || selected.length > 256)
    throw Error("The page block data is outside its supported bounds.")
  const ids = new Set<string>()
  for (const row of rows) {
    if (!row || typeof row.id !== "string" || !row.id || row.id.length > 256 || ids.has(row.id) ||
        !row.values || typeof row.values !== "object" || Array.isArray(row.values))
      throw Error("The page block record set is invalid.")
    ids.add(row.id)
  }
  const blocks = app.blocks ?? []
  const fields = new Map(app.model.fields.map(field => [field.key, field]))
  const selectedRow = selected ? rows.find(row => row.id === selected) : undefined
  const result: BlockValue[] = []
  for (const block of blocks) {
    if (block.kind === "instruction") {
      result.push({ id:block.key,kind:block.kind,label:block.label,value:block.text,detail:"" })
      continue
    }
    const matching = rows.filter(row => (!block.stage || row.values.stage === block.stage) &&
      (block.kind !== "count" || !block.field || ![undefined, null, ""].includes(read(row, fields.get(block.field), block.field) as string)))
    const filters = [block.stage ? "Stage · " + stageLabel(block.stage) : "All stages",
      block.kind === "count" && block.field ? "Has " + (fields.get(block.field)?.label ?? block.field) : ""]
      .filter(Boolean)
    const detail = filters.join(" · ")
    if (block.kind === "field") {
      const value = selectedRow ? display(read(selectedRow, fields.get(block.field), block.field), fields.get(block.field)) : "Select a record"
      result.push({ id:block.key,kind:block.kind,label:block.label,value,detail:selectedRow ? "Selected record" : "Record details" })
    } else if (block.kind === "count") {
      const total = matching.length
      result.push({ id:block.key,kind:block.kind,label:block.label,value:incomplete ? "At least " + formatNumber(total) : formatNumber(total),
        detail:(incomplete ? "More records may match" : detail) })
    } else if (block.kind === "total") {
      if (incomplete) {
        result.push({ id:block.key,kind:block.kind,label:block.label,value:"Unavailable",detail:"Load all matching records to calculate a total." })
        continue
      }
      const counted = fields.get(block.field)!
      if (counted.kind === "money") {
        const sum = moneyTotals(counted, matching)
        result.push({ id:block.key,kind:block.kind,label:block.label,value:sum ?? "Unavailable",detail:sum === undefined ? "Some amounts could not be read." : detail })
        continue
      }
      let total = 0
      let valid = true
      for (const row of matching) {
        const value = row.values[block.field]
        if (typeof value !== "number" || !Number.isSafeInteger(value) || !Number.isSafeInteger(total + value)) { valid = false; break }
        total += value
      }
      result.push({ id:block.key,kind:block.kind,label:block.label,value:valid ? formatNumber(total) : "Unavailable",
        detail:valid ? detail : "Values exceed the exact integer range." })
    } else {
      const listed = matching.slice(0, listLimit).map(row => display(read(row, fields.get(block.field), block.field), fields.get(block.field)))
      const hidden = matching.length - listed.length
      result.push({ id:block.key,kind:block.kind,label:block.label,value:incomplete ? "Partial list" : plural(matching.length, "record"),
        detail:listed.length ? listed.join(" · ") + (hidden > 0 ? " · +" + formatNumber(hidden) + " more" : "") : incomplete ? "No matches among loaded records" : "No matching records" })
    }
  }
  return result
}
