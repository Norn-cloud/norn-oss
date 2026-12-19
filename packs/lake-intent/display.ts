import { phrasePattern } from "./adapter/phrases.ts"
import type { Observation } from "./adapter/resolve.ts"
import type { Media } from "./media-samples.ts"

export const mail = {
  from: "Maya Hassan",
  address: "maya@example.org",
  subject: "East site expenses",
  body: "Hi team,\nI sent Ahmed 5k for the East site. Could you reconcile this with the transfer?\nThanks,\nMaya",
}

type Anchor = { field: string; segment: number; start: number; end: number }
export type Mention = Anchor & { id: string; label: string; quote: string; value: string }
const names: Record<string, string> = {
  amount: "Amount",
  fee: "Fee",
  reference: "Reference",
  name: "Recipient",
  site: "Site",
  request: "Request",
  dates: "When",
  priority: "Impact",
}

export function mentions(source: Observation, anchors: Anchor[]): Mention[] {
  const count = new Map<string, number>()
  const distinct = new Map(anchors.map((h) => [JSON.stringify([h.segment, h.start, h.end, h.field]), h]))
  return [...distinct.values()]
    .sort((a, b) => a.segment - b.segment || a.start - b.start)
    .map((hit) => {
      const quote = source.segments[hit.segment]!.text.slice(hit.start, hit.end)
      const number = quote.replaceAll(",", "").replace(/k$/i, "000")
      const value =
        hit.field === "amount" && /^\d+$/.test(number) && Number.isSafeInteger(Number(number))
          ? Number(number).toLocaleString("en-US")
          : quote
      const index = (count.get(hit.field) ?? 0) + 1
      count.set(hit.field, index)
      return {
        ...hit,
        id: index === 1 ? hit.field : hit.field + "-" + index,
        quote,
        value,
        label: names[hit.field] ?? hit.field,
      }
    })
}

export function phrase(source: Observation, field: string, text: string | undefined): Anchor[] {
  const pattern = phrasePattern(text)
  if (!pattern) return []
  for (const [segment, line] of source.segments.entries()) {
    const match = pattern.exec(line.text)
    if (match) return [{ field, segment, start: match.index, end: match.index + match[0].length }]
  }
  return []
}

export function receiptDetails(source: Observation): Anchor[] {
  const format = source.record
  if (source.source !== "media" || (format !== "pdf" && format !== "image")) return []
  function unique(field: string, label: RegExp, value: RegExp): Anchor[] {
    const matches: Anchor[] = []
    for (const [segment, row] of source.segments.entries()) {
      if ((row.kind !== "image" && row.kind !== "pdf") || row.kind !== format || row.page !== 1) continue
      const found = value.exec(row.text)
      if (!found) continue
      const prefix = row.text.slice(0, found.index).trim()
      const [x, y, , height] = row.box
      const labelled = prefix ? label.test(prefix) : source.segments.some((other) =>
        (other.kind === "pdf" || other.kind === "image") && other.kind === format && other.page === row.page &&
        other.box[0] + other.box[2] <= x && other.box[1] < y + height && other.box[1] + other.box[3] > y &&
        label.test(other.text.trim()))
      if (labelled) matches.push({ field, segment, start: found.index, end: found.index + found[0].length })
    }
    return matches.length === 1 ? matches : []
  }
  return [
    ...unique("fee", /^Transfer fee$/i, /\bEGP [0-9,]+\.[0-9]{2}$/),
    ...unique("reference", /^(?:Transaction ID|Reference)$/i, /\bFT-[0-9]{6}-[0-9]{5}$/),
  ]
}

export function previewBoxes(media: Media | undefined, source: Observation, hits: Mention[]) {
  if (!media?.page) return []
  return hits.flatMap((hit) => {
    const line = source.segments[hit.segment]
    if (!line || !(line.kind === "pdf" || line.kind === "image") || line.page !== 1) return []
    const [x, y, w, h] = line.box
    const quote = hit.quote
    const words = media.words.filter(
      (word) =>
        word.x + word.w / 2 >= x &&
        word.x + word.w / 2 <= x + w &&
        word.y + word.h / 2 >= y &&
        word.y + word.h / 2 <= y + h,
    )
    const parts = quote.trim().split(/\s+/)
    const matches = words.flatMap((_, index) =>
      parts.every((part, i) => words[index + i]?.text === part) ? [index] : [],
    )
    if (matches.length !== 1) return []
    const span = words.slice(matches[0]!, matches[0]! + parts.length)
    const minX = Math.min(...span.map((word) => word.x))
    const minY = Math.min(...span.map((word) => word.y))
    const box = {
      x: minX,
      y: minY,
      w: Math.max(...span.map((word) => word.x + word.w)) - minX,
      h: Math.max(...span.map((word) => word.y + word.h)) - minY,
    }
    const left = Math.max(0, box.x - 0.009)
    const top = Math.max(0, box.y - 0.006)
    return [
      {
        id: hit.id,
        quote,
        left: left * 100,
        top: top * 100,
        width: (Math.min(1, box.x + box.w + 0.009) - left) * 100,
        height: (Math.min(1, box.y + box.h + 0.006) - top) * 100,
      },
    ]
  })
}

export function folder(id: string, intent: string) {
  if (id === "pdf" || id === "image") return "receipts"
  if (id === "transfer" || id === "mail") return "incoming"
  if (id === "leave" || id === "audio") return "leave"
  if (id === "help" || id === "video") return "support"
  return intent === "leave" ? "leave" : intent === "help" ? "support" : "incoming"
}

export function requester(page: string) {
  return page === "requests" || page === "leave" || page === "support"
}
