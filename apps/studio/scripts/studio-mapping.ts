import type { AppDesign } from "../exact/blueprint.ts"
import { csvRanges, mappingPreview, MAX_TEST_INPUT_BYTES, MAX_TEST_ROWS } from "../exact/pipeline.ts"
import { reviewSource, type ReviewReading, type ReviewSpan, type ReviewTone } from "../exact/review.ts"

const palette: ReviewTone[] = ["indigo", "emerald", "violet", "amber", "sky", "rose"]

export function mappingSamples(app: AppDesign, text: string, preview = mappingPreview(app, text)) {
  if (!preview.headers.length || new TextEncoder().encode(text).length > MAX_TEST_INPUT_BYTES) return []
  const lines = text.replace(/^\ufeff/, "").split(/\r?\n/)
  return preview.rows.slice(0, MAX_TEST_ROWS).map(row => {
    const raw = lines[Number(row.line) - 1]!
    const ranges = row.mappings.length ? csvRanges(raw) : []
    const fields: ReviewSpan[] = []
    const label = (id: string) => app.model.fields.find(f => f.key === id)?.label ?? id
    const order = row.mappings.map((map, index) => {
      const tone = palette[index % palette.length]!
      const range = map.transform === "constant" ? undefined : ranges[preview.headers.indexOf(map.column)]
      const field = { id: map.field, label: label(map.field), tone, value: map.output }
      if (range && range.end > range.start)
        fields.push({ ...field, ...range, segment: 1, quote: raw.slice(range.start, range.end) })
      return { ...field, label: field.label + (map.transform === "constant" ? " · constant" : ""), linked: false, quote: "" }
    })
    const original = reviewSource({
      kind: "text", title: "Test input",
      segments: [{ text: lines[0]!, locator: "Header" }, { text: raw, locator: "Row " + row.line }],
      fields,
    })
    const source = { ...original, fields: order.map(field => original.fields.find(hit => hit.id === field.id) ?? field) }
    const steps: ReviewReading[] = row.steps.map((step, index) => ({
      id: step.key, label: String(index + 1) + ". " + step.label, record: label(step.field),
      icon: "symbol:layers", tone: step.error ? "rose" : step.skipped ? "indigo" : "emerald",
      value: step.error || (step.skipped ? "Skipped · condition did not match" : step.input + " → " + step.output),
    }))
    return { source, steps, line: row.line, reference: row.key, error: row.error }
  })
}
