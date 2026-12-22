import type { Blueprint } from "../exact/studio-schema.ts"
import { constraintChanges, relationChanges, tuples, type AccessRelation, type Condition, type Constraint, type Tuple } from "../exact/access-relation.ts"
import { relationText } from "../exact/security-model.ts"
import { principalsOf } from "./access-principals.ts"

export type SecurityImpact = { lines: string[]; widening: string[]; narrowing: string[] }
export type ImpactSide = { project: Blueprint; relation: AccessRelation }
type Person = { id: string; name: string }

const text = (value: string, limit = 64) => value.replace(/[\x00-\x1f\x7f\u200e\u200f\u061c\u202a-\u202e\u2066-\u2069]/g, "").slice(0, limit) || "Unnamed"
const byText = (a: string, b: string) => a < b ? -1 : a > b ? 1 : 0
const humanize = (value: string) => value.split(/[._-]/).filter(Boolean).map(part => part[0]!.toUpperCase() + part.slice(1)).join(" ")

export function securityImpact(live: ImpactSide, draft: ImpactSide, known: Person[]): SecurityImpact {
  const names = new Map(known.map(person => [person.id, person.name]))
  const before = relationText(live.project, live.relation), after = relationText(draft.project, draft.relation)
  const subject = (principal: string) => {
    const id = principal.slice(principal.indexOf(":") + 1)
    if (principal.startsWith("person:")) return text(names.get(id) || id)
    return "Role " + text(draft.project.duties.some(duty => duty.id === id) ? after.role(id) : before.role(id))
  }
  const when = (words: typeof after, tuple: Tuple, conditions: readonly Condition[]) =>
    conditions.length ? "only when " + words.conditions(conditions, tuple) : "always"
  const widening: string[] = [], narrowing: string[] = []
  const changes = relationChanges(tuples(live.relation, principalsOf(live.project)), tuples(draft.relation, principalsOf(draft.project)))
  for (const change of changes) {
    const words = change.kind === "lose" ? before : after
    const head = subject(change.tuple.principal) + " · " + text(words.capability(change.tuple), 160)
    if (change.kind === "gain" || change.kind === "lose") {
      const condition = change.tuple.conditions.length ? " " + text(when(words, change.tuple, change.tuple.conditions), 240) : ""
      ;(change.kind === "gain" ? widening : narrowing).push((change.kind === "gain" ? "Gain · " : "Lose · ") + head + condition)
    } else {
      const state = (words: typeof after, sets: readonly Condition[][]) => text(sets.map(set => when(words, change.tuple, set)).sort(byText).join(" or "), 160)
      const line = " · " + head + " · was " + state(before, change.before) + ", now " + state(after, change.after)
      ;(change.kind === "loosen" ? widening : narrowing).push((change.kind === "loosen" ? "Loosen" : "Tighten") + line)
    }
  }
  const describe = (words: typeof after, constraint: Constraint) => {
    if (constraint.kind === "guard") return words.action(constraint.target) + " checks " + humanize(constraint.label.split(".").at(-1) ?? constraint.label).toLowerCase()
    if (constraint.kind === "confidential") return words.action(constraint.target) + " outcomes stay confidential under " + words.marking(constraint.detail)
    if (constraint.kind === "separation") return words.action(constraint.target) + " keeps its " + humanize(constraint.label).toLowerCase() + " separation"
    const parts = constraint.target.split(".")
    const fieldName = draft.relation.objects.concat(live.relation.objects).some(object => object.id === constraint.target) ? "" : parts.pop()!
    const type = parts.join(".") || constraint.target
    return (fieldName ? words.field(type, fieldName) + " on " + words.object(type) : "Every " + words.object(type) + " record") + " carries " + words.marking(constraint.detail)
  }
  const altered = constraintChanges(live.relation, draft.relation)
  const changed = new Set(altered.filter(item => item.kind === "drop" && item.constraint.kind === "guard" && altered.some(other => other.kind === "add" &&
    other.constraint.kind === "guard" && other.constraint.target === item.constraint.target && other.constraint.label === item.constraint.label))
    .map(item => item.constraint.target + "|" + item.constraint.label))
  for (const item of altered) {
    const key = item.constraint.target + "|" + item.constraint.label
    if (item.constraint.kind === "guard" && changed.has(key)) {
      if (item.kind === "drop") widening.push("Change · " + text(describe(before, item.constraint), 240) + " differently")
      continue
    }
    if (item.kind === "drop") widening.push("Remove · " + text(describe(before, item.constraint), 240))
    else narrowing.push("Add · " + text(describe(after, item.constraint), 240))
  }
  widening.sort(byText)
  narrowing.sort(byText)
  const all = [...widening, ...narrowing]
  const lines = all.length > 100 ? [...all.slice(0, 99), all.length - 99 + " more changes"] : all
  return { lines, widening, narrowing }
}
