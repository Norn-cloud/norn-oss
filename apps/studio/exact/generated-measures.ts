import { programOf } from "./generated-people.ts"
import type { ActionEvidence } from "./generated-inputs.ts"

const dict = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value)

export type Spot = { type: string; property: string }
export type Join = { own: string; other: string }
export type Measure =
  | { kind: "limit"; field: string; most: number }
  | { kind: "part"; field: string; of: string }
  | { kind: "pair"; expected: Spot; actual: Spot; other: string; join: Join[] }

type Bound = { name: string; objectType: string }
export type MeasuredAction = { bindings: readonly Bound[]; evidence: ActionEvidence }

function parts(type: string, canonical: Record<string, unknown>): Measure[] {
  const rules = Array.isArray(canonical.invariants) ? canonical.invariants.filter(dict) : []
  return rules.flatMap((item): Measure[] => {
    const program = programOf(item.rule, new Map([["self", type]]))
    const op = program?.ops.get(program.result)
    if (!program || op?.kind !== "bin" || (op.fun !== "le" && op.fun !== "ge")) return []
    const left = program.slot(op.lhs), right = program.slot(op.rhs)
    if (left?.kind !== "field" || right?.kind !== "field" || left.property === right.property) return []
    const [field, of] = op.fun === "le" ? [left.property, right.property] : [right.property, left.property]
    return [{ kind: "part", field, of }]
  })
}

function limits(type: string, actions: readonly MeasuredAction[]): Measure[] {
  const found = new Map<string, Set<number>>()
  for (const { evidence } of actions) for (const limit of evidence.limits)
    if (limit.most && limit.field?.type === type && "value" in limit.bound) found.set(limit.field.property, (found.get(limit.field.property) ?? new Set()).add(limit.bound.value + limit.shift))
  return [...found].flatMap(([field, most]): Measure[] => most.size === 1 ? [{ kind: "limit", field, most: [...most][0]! }] : [])
}

function pairs(type: string, actions: readonly MeasuredAction[]): Measure[] {
  return actions.flatMap(({ bindings, evidence }) => evidence.differences.flatMap(({ left, right }): Measure[] => {
    const typeOf = (binding: string) => bindings.find(item => item.name === binding)?.objectType ?? ""
    const actual = { type: typeOf(left.binding), property: left.property }, expected = { type: typeOf(right.binding), property: right.property }
    if (!actual.type || !expected.type || actual.type === expected.type || ![actual.type, expected.type].includes(type)) return []
    const own = actual.type === type ? left.binding : right.binding, far = own === left.binding ? right.binding : left.binding
    const join = evidence.needs.flatMap((need): Join[] => !need.other || need.not ? [] :
      need.binding === own && need.other.binding === far ? [{ own: need.property, other: need.other.property }] :
      need.binding === far && need.other.binding === own ? [{ own: need.other.property, other: need.property }] : [])
    return join.length ? [{ kind: "pair", expected, actual, other: typeOf(far), join }] : []
  }))
}

export function measuresOf(type: string, canonical: unknown, actions: readonly MeasuredAction[]): Measure[] {
  const found = [...pairs(type, actions), ...parts(type, dict(canonical) ? canonical : {}), ...limits(type, actions)]
  return found.filter((item, at) => found.findIndex(other => JSON.stringify(other) === JSON.stringify(item)) === at)
}

export const spotsIn = (type: string, measure: Measure): Spot[] => measure.kind === "pair" ? [measure.expected, measure.actual] :
  measure.kind === "part" ? [{ type, property: measure.field }, { type, property: measure.of }] : [{ type, property: measure.field }]

