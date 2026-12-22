export type LimitVersion = { release: number; at: string; by: string; most: string | null }
export type ValueLimit = { object: string; field: string; action: string; rule: string; versions: LimitVersion[] }
export type LimitStep = { id: "guard" | "limit" | "before" | "changer" | "since" | "release" | "now"; label: string; text: string }
export type LimitCheck = { steps: LimitStep[]; fixed: boolean }

export const noLimit = (): LimitCheck => ({ steps: [], fixed: false })

export function limitAt(limit: ValueLimit | undefined, ms: number, value: (most: string) => string, at: (ms: number) => string): LimitCheck {
  const place = limit ? limit.versions.findLastIndex(version => Date.parse(version.at) <= ms) : -1, held = limit?.versions[place]
  if (!limit || !held?.most) return noLimit()
  const made = ({ by, at: when, release }: LimitVersion, label: string): LimitStep[] => [...by ? [{ id: "changer" as const, label, text: by }] : [],
    { id: "since", label, text: at(Date.parse(when)) }, { id: "release", label, text: String(release) }]
  const before = limit.versions[place - 1], last = limit.versions.at(-1)!
  return { fixed: limit.versions.length === 1, steps: [
    ...limit.rule ? [{ id: "guard" as const, label: "", text: limit.rule }] : [], { id: "limit", label: "", text: value(held.most) },
    ...before ? [...before.most === null ? [] : [{ id: "before" as const, label: "", text: before.most && value(before.most) }], ...made(held, "")] : [],
    ...last !== held && last.most !== null ? [{ id: "now" as const, label: "now", text: last.most && value(last.most) }, ...made(last, "now")] : [],
  ] }
}
