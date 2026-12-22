import type { AppDesign, AppField } from "../exact/blueprint.ts"
import type { mappingPreview } from "../exact/pipeline.ts"
import { receivableColumns } from "../exact/receivables-import.ts"
import { reviewSource, reviewSummary, type ReviewDataType, type ReviewReading, type ReviewSpan, type ReviewTone, type ReviewValue } from "../exact/review.ts"
import type { MappingSample } from "../exact/studio-view.ts"

const palette: ReviewTone[] = ["indigo", "emerald", "violet", "amber", "sky", "rose"]
const fieldTypes: Record<AppField["kind"],ReviewDataType | undefined> = { text: "Text", int: "Number", date: "Date", bool: undefined, money: "Money", person: "Reference", link: "Reference" }

export function mappingSamples(app: AppDesign, preview: ReturnType<typeof mappingPreview>): MappingSample[] {
  const targets = app.kind === "receivables" ? receivableColumns : app.model.fields.map(field => ({
    key: field.key, label: field.label + (field.kind === "bool" ? " · True or false" : ""), dataType: fieldTypes[field.kind],
  }))
  const model = new Map(targets.map(field => [field.key,field]))
  const label = (id: string) => model.get(id)?.label ?? id
  const columns = new Map(preview.headers.map((name,index) => [name,index]))
  return preview.samples.map(({row,text,ranges}) => {
    const fields: ReviewSpan[] = []
    const unlinked: ReviewValue[] = []
    const missing: { id: string; label: string; dataType?: ReviewDataType }[] = []
    const mapped = new Map(row.mappings.map(item => [item.field,item.output]))
    const order: string[] = []
    for (const [index,map] of (ranges ? app.pipeline!.fields : []).entries()) {
      const id = map.field
      const dataType = model.get(id)?.dataType
      const target = { id, label: label(id), ...(dataType && {dataType}) }
      const constant = map.transform === "constant"
      const range = constant ? undefined : ranges?.[columns.get(map.column) ?? -1]
      if (!constant && !range) {
        missing.push(target)
        continue
      }
      const value = mapped.get(id)
      if (value === undefined) throw Error("Missing mapped value for " + id)
      const field = { ...target, tone: palette[index % palette.length]!, value }
      order.push(id)
      if (range && range.end > range.start)
        fields.push({ ...field, ...range, segment: 1, quote: text.slice(range.start,range.end) })
      else unlinked.push({ ...field, label: field.label + (constant ? " · Constant" : " · Empty cell") })
    }
    const source = reviewSource({
      kind: "text", title: "Test input",
      segments: [{ text: preview.header, locator: "Header" }, { text, locator: "Row " + row.line }],
      fields, missing,
    })
    if (unlinked.length) {
      const summary = reviewSummary({ title: source.title, notice: "No source span for a constant or empty cell.", fields: unlinked })
      const all = new Map([...source.fields,...summary.fields].map(field => [field.id,field]))
      source.fields = order.map(id => all.get(id)!)
    }
    const steps: ReviewReading[] = row.steps.map((step, index) => ({
      id: step.key, label: String(index + 1) + ". " + step.label, record: label(step.field),
      icon: "symbol:layers", tone: step.error ? "rose" : step.skipped ? "indigo" : "emerald",
      value: step.error || (step.skipped ? "Skipped · condition did not match" : step.input + " → " + step.output),
    }))
    return { source, steps, line: row.line, reference: row.key, error: row.error }
  })
}
