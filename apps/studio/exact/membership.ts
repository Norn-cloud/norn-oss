import { humanizeType } from "./objects.ts"
import { displayName } from "./ontology.ts"

type Json = Record<string, unknown>
const dict = (value: unknown): value is Json => !!value && typeof value === "object" && !Array.isArray(value)
const word = (value: unknown): value is string => typeof value === "string" && value.trim() === value && value !== "" && !/[\x00-\x1f\x7f]/.test(value)
const words = (value: unknown): value is string[] => Array.isArray(value) && value.every(word) && new Set(value).size === value.length
const only = (value: Json, ...keys: string[]) => Object.keys(value).every(key => keys.includes(key))

const blank = { type: "", typeId: "", subject: "", status: "", active: [] as string[], from: "", until: "", zone: "", keeper: "", keepers: [] as string[], exempt: [] as string[] }
export type Membership = typeof blank & { state: "" | "none" | "unreadable" | "declared" }

export const unknownMembership: Membership = { ...blank, state: "" }

function declared(payload: unknown): Membership | undefined {
  if (!dict(payload) || payload.membershipVersion !== "0.1" ||
      !only(payload, "membershipVersion", "objectType", "subject", "status", "active", "from", "until", "timezone", "keepers", "withoutRecord")) return
  const { objectType, subject, status, active, from, until, timezone, keepers, withoutRecord = [] } = payload
  if (!word(objectType) || !word(subject) || !word(status) || !words(active) || !active.length ||
      (from !== undefined && !word(from)) || (until !== undefined && !word(until)) || !word(timezone) || !words(withoutRecord) ||
      !dict(keepers) || !only(keepers, "property", "anyOf") || !word(keepers.property) || !words(keepers.anyOf) || !keepers.anyOf.length) return
  return { state: "declared", type: humanizeType(objectType), typeId: objectType, subject: displayName(subject), status: displayName(status), active,
    from: from ? displayName(from) : "", until: until ? displayName(until) : "", zone: timezone,
    keeper: displayName(keepers.property), keepers: keepers.anyOf, exempt: withoutRecord }
}

export function projectMembership(artifacts: readonly unknown[]): Membership {
  const found = artifacts.flatMap(raw => {
    const artifact = dict(raw) && dict(raw.artifact) ? raw.artifact : raw
    return dict(artifact) && artifact.kind === "membership" ? [artifact.payload] : []
  })
  if (!found.length) return { ...blank, state: "none" }
  return (found.length === 1 ? declared(found[0]) : undefined) ?? { ...blank, state: "unreadable" }
}
