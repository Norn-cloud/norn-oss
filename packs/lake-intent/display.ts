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
  amount: "Transfer amount",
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
  if (!text) return []
  const words = text.match(/[\p{L}\p{M}\p{N}]+/gu)
  if (!words?.length) return []
  const pattern = new RegExp(
    String.raw`(?<![\p{L}\p{M}\p{N}])` +
      words.join(String.raw`[^\p{L}\p{M}\p{N}\n\r]{1,8}`) +
      String.raw`(?![\p{L}\p{M}\p{N}])`,
    "iu",
  )
  for (const [segment, line] of source.segments.entries()) {
    const match = pattern.exec(line.text)
    if (match) return [{ field, segment, start: match.index, end: match.index + match[0].length }]
  }
  return []
}

export function previewBoxes(media: Media | undefined, source: Observation, hits: Mention[]) {
  if (!media?.page) return []
  return hits.flatMap((hit) => {
    const line = source.segments[hit.segment]
    if (!line || !(line.kind === "pdf" || line.kind === "image") || line.page !== 1) return []
    const [x, y, w, h] = line.box
    const quote = hit.quote
    const matches = media.words.filter(
      (word) =>
        word.text === quote &&
        word.x + word.w / 2 >= x &&
        word.x + word.w / 2 <= x + w &&
        word.y + word.h / 2 >= y &&
        word.y + word.h / 2 <= y + h,
    )
    if (matches.length !== 1) return []
    const box = matches[0]!
    const left = Math.max(0, box.x - 0.012)
    const top = Math.max(0, box.y - 0.012)
    return [
      {
        id: hit.id,
        quote,
        left: left * 100,
        top: top * 100,
        width: (Math.min(1, box.x + box.w + 0.012) - left) * 100,
        height: (Math.min(1, box.y + box.h + 0.012) - top) * 100,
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
