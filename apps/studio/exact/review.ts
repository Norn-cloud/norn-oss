import { requirePresentation, uiLimits, type Cardinality, type Limits } from "./cardinality.ts"

const tones = ["violet", "indigo", "sky", "emerald", "gold", "amber", "rose", "neutral"] as const
export type ReviewTone = (typeof tones)[number]
const dataTypes = ["Text", "Date", "Money", "Number", "Reference", "Person", "Location"] as const
export type ReviewDataType = (typeof dataTypes)[number]
function fieldType(value?: ReviewDataType) {
  if (value === undefined) return ""
  if (!dataTypes.includes(value)) throw Error("Unknown field type")
  return value
}
export type ReviewValue = { dataType?: ReviewDataType; id: string; label: string; tone: ReviewTone; value: string }
export type ReviewReading = ReviewValue & { icon: string; record: string }
export type ReviewSummary = {
  title: string
  notice: string
  readings?: readonly ReviewReading[]
  fields: readonly ReviewValue[]
}
export type ReviewSegment = { text: string; locator: string; point?: string }
export type ReviewSpan = {
  dataType?: ReviewDataType
  id: string
  label: string
  tone: ReviewTone
  segment: number
  start: number
  end: number
  quote?: string
  value?: string
}
export type ReviewBox = { id: string; left: number; top: number; width: number; height: number }
export type ReviewInput = {
  title: string
  kind: "text" | "email" | "image" | "pdf" | "audio" | "video"
  sender?: { name: string; address: string }
  stamp?: string
  originalPath?: string
  preview?: string
  segments: readonly ReviewSegment[]
  fields: readonly ReviewSpan[]
  missing?: readonly { id: string; label: string; dataType?: ReviewDataType }[]
  boxes?: readonly ReviewBox[]
}
type Chunk = { id: string; text: string; field: string; tone: ReviewTone }
type Paragraph = { id: string; chunks: Chunk[] }

function checkField(id: string, tone: ReviewTone, seen: { has(id: string): boolean }) {
  if (typeof id !== "string" || !/^[\w.:-]+$/.test(id) || seen.has(id))
    throw Error("Invalid or duplicate field ID")
  if (!tones.includes(tone)) throw Error("Unknown field color")
}
export function localPath(path: string | undefined) {
  if (path === undefined || path === "") return ""
  if (typeof path !== "string" || !/^\/(?!\/)/.test(path) || /[\\\u0000-\u0020\u007f]/.test(path))
    throw Error("Invalid source path")
  return path
}

function boundary(text: string, offset: number) {
  return (
    Number.isSafeInteger(offset) &&
    offset >= 0 &&
    offset <= text.length &&
    !(
      offset > 0 &&
      offset < text.length &&
      /[\ud800-\udbff]/.test(text[offset - 1]!) &&
      /[\udc00-\udfff]/.test(text[offset]!)
    )
  )
}

export type IntentHighlight = { role: "intent" | "choice"; start: number; end: number }

export function intentRuns(value: string, highlights: readonly IntentHighlight[]) {
  const runs: { id: string; role: IntentHighlight["role"] | "text"; start: number; end: number; text: string }[] = []
  let cursor = 0
  let slot = false
  function push(end: number, role: IntentHighlight["role"] | "text") {
    runs.push({ id: String(cursor), role, start: cursor, end, text: value.slice(cursor, end) })
    cursor = end
  }
  for (const { role, start, end } of [...highlights].sort((a, b) => a.start - b.start)) {
    if (!boundary(value, start) || !boundary(value, end) || start < cursor || end <= start)
      throw Error("Invalid message highlight")
    if (role === "choice") {
      if (slot) throw Error("Ambiguous insertion point")
      slot = true
    } else if (role !== "intent") throw Error("Unknown message highlight")
    if (start > cursor) push(start, "text")
    push(end, role)
  }
  if (cursor < value.length) push(value.length, "text")
  if (!slot) push(value.length, "choice")
  return runs
}

function projectBox(box: ReviewBox, quote: string) {
  const { id, left, top, width, height } = box
  if (
    ![left, top, width, height].every(Number.isFinite) ||
    left < 0 ||
    top < 0 ||
    width <= 0 ||
    height <= 0 ||
    left + width > 100.000001 ||
    top + height > 100.000001
  )
    throw Error("Invalid page rectangle")
  return { id, quote, left, top, width, height }
}

export function reviewSource(input: ReviewInput) {
  const preview = localPath(input.preview)
  const originalPath = localPath(input.originalPath)
  if (preview && input.kind !== "image" && input.kind !== "pdf") throw Error("Unexpected preview")
  if (!originalPath && (input.kind === "audio" || input.kind === "video")) throw Error("Missing recording")
  const mailFrom = input.sender?.name.trim() ?? ""
  const initials = mailFrom
    ? mailFrom
        .split(/\s+/u)
        .slice(0, 2)
        .map((s) => Array.from(s)[0])
        .join("")
        .toUpperCase()
    : ""
  const byLine = input.segments.map(() => [] as ReviewSpan[])
  const quotes = new Map<string, string>()
  const colors = new Map<string, ReviewTone>()
  for (const field of input.fields) {
    const { id, segment, start, end } = field
    const text = input.segments[segment]?.text
    checkField(id, field.tone, quotes)
    if (
      !Number.isSafeInteger(segment) ||
      typeof text !== "string" ||
      !boundary(text, start) ||
      !boundary(text, end) ||
      end <= start
    )
      throw Error("Invalid source span")
    const quote = text.slice(start, end)
    if (field.quote !== undefined && quote !== field.quote) throw Error("Source quote changed")
    quotes.set(id, quote)
    colors.set(id, field.tone)
    byLine[segment]!.push(field)
  }
  const expected = new Set(quotes.keys())
  const missing = (input.missing ?? []).map(({ id, label, dataType }) => {
    checkField(id, "neutral", expected)
    expected.add(id)
    return { id, label, dataType: fieldType(dataType) }
  })
  const offsets = new Map<string, number>()
  const linked = new Set<string>()
  const boxes = (input.boxes ?? []).map((box) => {
    const quote = quotes.get(box.id)
    if (!preview || !quote || linked.has(box.id)) throw Error("Unmatched or duplicate page rectangle")
    linked.add(box.id)
    return { ...projectBox(box, quote), tone: colors.get(box.id)! }
  })
  const lines = input.segments.map(({ text, locator, point }, index) => {
    const hits = byLine[index]!.sort((a, b) => a.start - b.start || b.end - a.end)
    const paragraphs: Paragraph[] = [{ id: "0", chunks: [] }]
    let cursor = 0
    function push(end: number, field?: ReviewSpan) {
      text
        .slice(cursor, end)
        .split("\n")
        .forEach((value, i) => {
          if (i) paragraphs.push({ id: String(paragraphs.length), chunks: [] })
          if (value)
            paragraphs.at(-1)!.chunks.push({
              id: String(cursor),
              text: value,
              field: field?.id ?? "",
              tone: field?.tone ?? "neutral",
            })
        })
      cursor = end
    }
    const highlights = hits.map((hit) => {
      const quote = quotes.get(hit.id)!
      if (!preview && hit.start >= cursor && !/[\n\r]/.test(quote)) {
        push(hit.start)
        push(hit.end, hit)
        linked.add(hit.id)
      }
      return { id: hit.id, label: hit.label, quote, span: "Characters " + (hit.start + 1) + "–" + hit.end }
    })
    push(text.length)
    for (const paragraph of paragraphs) {
      const mentions = paragraph.chunks.filter((chunk) => chunk.field)
      if (mentions.length > 1 && mentions.length <= 6) {
        const step = Math.min(7, 22 / (mentions.length - 1))
        mentions.forEach((chunk, ordinal) => offsets.set(chunk.field, (ordinal - (mentions.length - 1) / 2) * step))
      }
    }
    return { id: String(index), locator, paragraphs, point: point ?? "", highlights }
  })
  const fields = input.fields.map(({ id, label, tone, value, dataType }) => {
    const quote = quotes.get(id)!
    return { id, label, quote, value: value ?? quote, tone, dataType: fieldType(dataType), offset: offsets.get(id) ?? 0, linked: linked.has(id) }
  })
  return {
    title: input.title,
    kind: input.kind,
    notice: "",
    readings: [] as ReviewReading[],
    stamp: input.stamp ?? "",
    mailFrom,
    initials,
    address: input.sender?.address ?? "",
    originalPath,
    preview,
    original: input.segments.map((s) => s.text).join("\n"),
    lines,
    boxes,
    fields,
    missing,
  }
}

export function reviewSummary(input: ReviewSummary) {
  if (!input.notice.trim()) throw Error("Missing source notice")
  const checked = (rows: readonly ReviewValue[]) => {
    const ids = new Set<string>()
    return rows.map(({ id, label, tone, value, dataType }) => {
      checkField(id, tone, ids)
      ids.add(id)
      return { id, label, tone, value, dataType: fieldType(dataType) }
    })
  }
  const sources = input.readings ?? []
  const readings = checked(sources).map((row, i) => {
    const { icon, record } = sources[i]!
    if (!/^(?:symbol:[a-z0-9._-]+|assets\/[a-zA-Z0-9_-]+\.(?:png|svg))$/.test(icon))
      throw Error("Invalid source icon")
    return { id: row.id, tone: row.tone, label: row.label, value: row.value, icon, record }
  })
  return {
    ...reviewSource({ title: input.title, kind: "text", segments: [], fields: [] }),
    kind: "summary" as const,
    notice: input.notice,
    readings,
    fields: checked(input.fields).map((row) => ({ ...row, linked: false, quote: "", offset: 0 })),
  }
}

export type ReviewSource = ReturnType<typeof reviewSource> | ReturnType<typeof reviewSummary>
export type ReviewOption = {
  id: string
  title: string
  detail: string
  chip?: string
  week?: readonly { id: string; day: string; value: string; marked: boolean }[]
}

export function reviewChoices(
  source: Extract<Cardinality, { kind: "fixed" | "collection" }>,
  options: readonly ReviewOption[],
  limits: Limits = uiLimits(),
) {
  if (source.kind === "fixed" && source.size !== options.length) throw Error("Declared option count changed")
  const cards = source.kind === "fixed" && source.size > 0 && source.size <= limits.cards
  requirePresentation(source, cards ? "cards" : "picker", limits)
  const ids = new Set<string>()
  const items = options.map(({ id, title, detail, chip, week }) => {
    if (typeof id !== "string" || !id.trim() || ids.has(id)) throw Error("Missing or duplicate review choice")
    ids.add(id)
    if (week?.length && (week.length !== 7 || new Set(week.map((day) => day.id)).size !== 7))
      throw Error("Invalid review week")
    return {
      id,
      title,
      detail,
      chip: chip ?? "",
      week: (week ?? []).map(({ id, day, value, marked }) => ({ id, day, value, marked })),
    }
  })
  return { items, cards, limit: limits.preview }
}
