import { exactOf } from "./rule-limits.ts"

export type LimitVersion = { release: number; at: string; by: string; most: string | null }
export type ValueLimit = { object: string; field: string; action: string; start: "installed" | "added" | "unread"; versions: LimitVersion[] }
export type LimitLine = { id: string; place: "then" | "later" | "now"; value: string; change: "raised" | "lowered" | "added" | "removed" | "none" | "unread"; before: string; by: string; at: string; release: number }

const shownSteps = 4

function higher(a: string, b: string) {
  const [left, right] = [exactOf(a), exactOf(b)]
  if (!left || !right) return undefined
  const scale = Math.max(left.scale, right.scale), size = (item: typeof left) => item.steps * 10n ** BigInt(scale - item.scale)
  return size(left) > size(right)
}

export function limitLines(limit: ValueLimit | undefined, ms: number, value: (most: string) => string, at: (ms: number) => string): LimitLine[] {
  if (!limit || limit.versions.some(version => version.most === null)) return []
  const { versions, start } = limit, place = versions.findLastIndex(version => Date.parse(version.at) <= ms)
  const line = (index: number, where: LimitLine["place"]): LimitLine => {
    const { by, at: when, release } = versions[index]!, most = versions[index]!.most ?? "", before = versions[index - 1]?.most ?? ""
    const change = !index && start !== "added" ? start === "unread" ? "unread" : "none" : !most ? "removed" : !before ? "added" : higher(most, before) ? "raised" : "lowered"
    return { id: String(release), place: where, value: most && value(most), change, before: before && value(before), by, at: change === "none" || change === "unread" ? "" : at(Date.parse(when)), release }
  }
  const held: LimitLine[] = place < 0 ? start === "unread" ? [{ id: "then", place: "then", value: "", change: "unread", before: "", by: "", at: "", release: 0 }] : [] : versions[place]!.most ? [line(place, "then")] : []
  if (!held.length) return []
  const later = versions.slice(place + 1).map((_, index) => line(place + 1 + index, place + 2 + index === versions.length ? "now" : "later"))
  return [...held, ...later.slice(-shownSteps)]
}
