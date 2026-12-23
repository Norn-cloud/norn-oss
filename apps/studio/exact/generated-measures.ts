import { programOf } from "./generated-people.ts"
import type { ActionEvidence, Late } from "./generated-inputs.ts"
import { leaves } from "./rule-limits.ts"

const dict = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value)

export type Spot = { type: string; property: string }
export type Join = { own: string; other: string }
export type Measure =
  | { kind: "limit"; field: string; most: number | string }
  | { kind: "part"; field: string; of: string }
  | { kind: "pair"; expected: Spot; actual: Spot; other: string; join: Join[] }

type Bound = { name: string; objectType: string; mode: string }
export type MeasuredAction = { bindings: readonly Bound[]; evidence: ActionEvidence }

const fills = (type: string, field: string, of: string, actions: readonly MeasuredAction[]) => actions.some(({ bindings, evidence }) => bindings.some(({ name, objectType, mode }) => {
  const written = objectType === type && mode !== "produce" ? evidence.writes.filter(write => write.binding === name).map(write => write.property) : []
  return written.includes(field) && !written.includes(of)
}))

function parts(type: string, canonical: Record<string, unknown>, actions: readonly MeasuredAction[]): Measure[] {
  const rules = Array.isArray(canonical.invariants) ? canonical.invariants.filter(dict) : []
  return rules.flatMap((item): Measure[] => {
    const program = programOf(item.rule, new Map([["self", type]]))
    const op = program?.ops.get(program.result)
    if (!program || op?.kind !== "bin" || (op.fun !== "le" && op.fun !== "ge")) return []
    const left = program.slot(op.lhs), right = program.slot(op.rhs)
    if (left?.kind !== "field" || right?.kind !== "field" || left.property === right.property) return []
    const [field, of] = op.fun === "le" ? [left.property, right.property] : [right.property, left.property]
    return fills(type, field, of, actions) ? [{ kind: "part", field, of }] : []
  })
}

function limits(type: string, actions: readonly MeasuredAction[]): Measure[] {
  const found = new Map<string, Set<number | string>>()
  for (const { evidence } of actions) for (const limit of evidence.limits) {
    if (!limit.most || limit.field?.type !== type || !("value" in limit.bound)) continue
    const { value } = limit.bound, most = typeof value === "number" ? value + limit.shift : limit.shift === 0 ? value : undefined
    if (most !== undefined) found.set(limit.field.property, (found.get(limit.field.property) ?? new Set()).add(most))
  }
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
  const found = [...pairs(type, actions), ...parts(type, dict(canonical) ? canonical : {}, actions), ...limits(type, actions)]
  return found.filter((item, at) => found.findIndex(other => JSON.stringify(other) === JSON.stringify(item)) === at)
}

export const spotsIn = (type: string, measure: Measure): Spot[] => measure.kind === "pair" ? [measure.expected, measure.actual] :
  measure.kind === "part" ? [{ type, property: measure.field }, { type, property: measure.of }] : [{ type, property: measure.field }]


const clock = ["__norn_now", "__norn_today"]

export type Trace = { type: string; join: Join[]; at: string; by: string; action: string; label: string; only: { property: string; value: string } | null; to: string; loose?: boolean; wrote?: string[]; count?: string }
export type Path = { property: string; starts: string[]; moves: { from: string; to: string; back: boolean; weight: number }[] }
export type Trend = { field: string; by: string }

export const stampedIn = (type: string, actions: readonly MeasuredAction[]) => [...new Set(actions.flatMap(action => action.evidence.writes.flatMap(item =>
  item.type === type && item.slot?.kind === "input" && clock.includes(item.slot.key) ? [item.property] : [])))]

export const lateOf = (type: string, actions: readonly MeasuredAction[], dated: (property: string) => boolean): Late | null =>
  actions.flatMap(action => action.evidence.lates).find(item => item.type === type && [item.done, item.due].every(dated)) ?? null

export const madeOf = (type: string, measures: readonly Measure[], actions: readonly MeasuredAction[]) => [...new Set(actions.flatMap(({ evidence }) => evidence.limits.flatMap(limit =>
  limit.field?.type !== type || !measures.some(item => item.kind === "limit" && item.field === limit.field!.property) ? [] : leaves(limit.value).flatMap(leaf =>
    "input" in leaf ? evidence.writes.filter(item => item.type === type && item.slot?.kind === "input" && item.slot.key === leaf.input).map(item => item.property) : []))))]

type Tracked = MeasuredAction & { id: string; label: string; separation: readonly string[]; moves: readonly { binding: string; property: string; from: string; to: string; back: boolean }[] }
type Shapes = (type: string) => { keys: readonly (readonly string[])[] } | undefined

function joined(type: string, shapes: Shapes, action: Tracked, owner: Bound, other: Bound): Join[] {
  const single = (own: string) => own === "id" || !!shapes(type)?.keys.some(key => key.length === 1 && key[0] === own)
  const keyed = (own: string, far: string) => single(own) || !!shapes(other.objectType)?.keys.flat().includes(far)
  const { writes, needs } = action.evidence, found = new Map<string, string>()
  const equal = (place: { binding: string; property: string }) => place.binding === owner.name ? place.property : needs.flatMap(need => !need.other || need.not ? [] :
    need.binding === place.binding && need.property === place.property && need.other.binding === owner.name ? [need.other.property] :
    need.other.binding === place.binding && need.other.property === place.property && need.binding === owner.name ? [need.property] : [])[0]
  const entered = (key: string) => writes.find(item => item.binding === owner.name && item.slot?.kind === "input" && item.slot.key === key && item.property !== "id" && single(item.property))?.property
  for (const write of writes) if (write.binding === other.name && write.slot) {
    const own = write.slot.kind === "field" ? equal(write.slot) : write.slot.kind === "input" ? entered(write.slot.key) : undefined
    if (own && keyed(own, write.property)) found.set(write.property, own)
  }
  if (!found.size) for (const need of needs) {
    const own = need.other && !need.not && need.binding === other.name ? equal(need.other) : undefined
    if (own && keyed(own, need.property)) found.set(need.property, own)
  }
  return [...found].map(([far, own]) => ({ own, other: far }))
}

export function tracesOf(type: string, property: string, actions: readonly Tracked[], shapes: Shapes): Trace[] {
  const rewritten = (target: string, name: string) => actions.some(action => action.bindings.some(item => item.objectType === target && item.mode !== "produce" &&
    action.evidence.writes.some(write => write.binding === item.name && write.property === name)))
  const marks = actions.flatMap(action => action.bindings.flatMap(binding => {
    const { writes, saved } = action.evidence, written = writes.filter(item => item.binding === binding.name)
    const by = written.find(item => item.slot?.kind === "actor")?.property ?? "", at = clock.flatMap(key => written.find(item => item.slot?.kind === "input" && item.slot.key === key) ?? [])[0]?.property ?? ""
    const names = saved.filter(item => item.binding === binding.name && typeof item.value === "string" && item.value && !rewritten(binding.objectType, item.property))
    return by || at ? [{ action, binding, by, at, names }] : []
  }))
  const loose = (target: string, by: string, at: string) => !!by && !!at && actions.some(({ evidence }) => evidence.writes.some(write => write.type === target && write.property === at && write.slot &&
    !evidence.writes.some(other => other.binding === write.binding && other.property === by)))
  const counted = (action: Tracked, binding: Bound) => action.evidence.saved.find(({ binding: name, property: key, sum }) => {
    if (name !== binding.name || !sum || !("op" in sum) || sum.op === "mul") return false
    const own = (side: typeof sum.left) => "binding" in side && side.binding === name && side.property === key
    const step = (side: typeof sum.left) => "value" in side && typeof side.value === "number" && side.value !== 0
    return own(sum.left) && step(sum.right) && !actions.some(other => other.bindings.some(item => item.objectType === binding.objectType && item.mode !== "produce" && !(other === action && item === binding) &&
      other.evidence.writes.some(write => write.binding === item.name && write.property === key)))
  })?.property
  const traces = marks.flatMap((mark): Trace[] => {
    const { action, binding, by, at, names } = mark, own = binding.objectType === type
    const owner = own ? binding : action.bindings.find(item => item.objectType === type)
    const join = own || !owner ? [] : joined(type, shapes, action, owner, binding)
    if (!owner || (!own && !join.length)) return []
    const rivals = marks.filter(other => other !== mark && other.binding.objectType === binding.objectType && ((by && other.by === by) || (at && other.at === at)))
    const name = names.find(item => rivals.every(rival => rival.names.some(other => other.property === item.property && other.value !== item.value)))
    if (rivals.length && !name) return []
    const state = action.evidence.saved.find(item => item.binding === owner.name && item.property === property)?.value
    const count = counted(action, binding)
    return [{ type: binding.objectType, join, at, by, ...binding.mode === "produce" ? {} : { wrote: action.evidence.writes.filter(item => item.binding === binding.name).map(item => item.property) }, ...count ? { count } : {}, action: action.id, label: action.label, only: rivals.length && name ? { property: name.property, value: String(name.value) } : null, to: typeof state === "string" ? state : "", ...loose(binding.objectType, by, at) ? { loose: true } : {} }]
  })
  return traces.filter(trace => trace.at || !traces.some(other => other.action === trace.action && other.at))
}

export function makerOf(type: string, actions: readonly Tracked[]): string {
  const written = actions.flatMap(action => action.bindings.filter(binding => binding.objectType === type).flatMap(binding =>
    action.evidence.writes.filter(write => write.binding === binding.name).map(write => ({ property: write.property, signs: binding.mode === "produce" && write.slot?.kind === "actor" }))))
  const makers = [...new Set(written.flatMap(item => item.signs ? [item.property] : []))].filter(key => written.every(item => item.property !== key || item.signs))
  return makers.length === 1 ? makers[0]! : ""
}

export function pathOf(type: string, property: string, actions: readonly Tracked[], fixed: readonly { from: string; to: string }[], first: readonly string[]): Path | null {
  if (!property) return null
  const found = actions.flatMap(action => action.moves.filter(move => move.property === property && action.bindings.some(item => item.name === move.binding && item.objectType === type))
    .map(({ from, to, back }) => ({ from, to, back, weight: action.bindings.some(item => item.objectType === type && item.mode === "produce") ? 0 : action.evidence.writes.length + (action.evidence.apart.length || action.separation.length ? 100 : 0) })))
  const moves = found.length ? found : fixed.map(move => ({ ...move, back: first.includes(move.to), weight: 0 }))
  const made = actions.flatMap(action => action.evidence.saved.flatMap(item => item.property === property && typeof item.value === "string" &&
    action.bindings.some(binding => binding.name === item.binding && binding.mode === "produce" && binding.objectType === type) ? [item.value] : []))
  const starts = [...new Set(made.length ? made : first)]
  return moves.length && starts.length ? { property, starts, moves } : null
}

export const standingOf = (type: string, property: string, actions: readonly Tracked[]) => [...new Set(actions.flatMap(action =>
  action.bindings.filter(binding => binding.objectType === type && binding.mode !== "produce" && !action.moves.some(move => move.binding === binding.name)).flatMap(binding =>
    action.evidence.needs.flatMap(need => need.binding === binding.name && need.property === property && !need.other && !need.not && typeof need.value === "string" ? [need.value] : []))))]

export function trendOf(type: string, measures: readonly Measure[], actions: readonly Tracked[], priced: ReadonlySet<string>, grouping: ReadonlySet<string>): Trend | null {
  const limited = new Set(measures.flatMap(item => item.kind === "limit" ? [item.field] : []))
  for (const action of actions) for (const limit of action.evidence.limits) {
    if (limit.field?.type !== type || !limited.has(limit.field.property) || !("op" in limit.value) || limit.value.op !== "mul") continue
    const typed = action.evidence.writes.flatMap(item => item.type === type && item.slot?.kind === "input" ? [{ key: item.slot.key, property: item.property }] : [])
    const inputs = leaves(limit.value).flatMap(leaf => "input" in leaf ? [leaf.input] : [])
    const field = typed.find(item => inputs.includes(item.key) && priced.has(item.property))?.property
    const groups = [...new Set(typed.filter(item => grouping.has(item.property)).map(item => item.property))]
    if (field && groups.length === 1) return { field, by: groups[0]! }
  }
  return null
}

export function walked(path: Path | null, state: string): string[] {
  if (!path || !state) return []
  const ahead = path.moves.filter(move => !move.back)
  const onward = (from: string, seen: readonly string[]): string[] => {
    const next = ahead.filter(move => move.from === from && !seen.includes(move.to)).map(move => ({ move, rest: onward(move.to, [...seen, move.to]) }))
      .sort((a, b) => b.rest.length - a.rest.length || b.move.weight - a.move.weight)[0]
    return next ? [next.move.to, ...next.rest] : []
  }
  const reach = (from: string, seen: readonly string[]): string[] | null => {
    if (from === state) return []
    for (const move of ahead) if (move.from === from && !seen.includes(move.to)) {
      const rest = reach(move.to, [...seen, move.to])
      if (rest) return [move.to, ...rest]
    }
    return null
  }
  const routes = path.starts.flatMap(start => {
    const way = reach(start, [start])
    return way ? [[start, ...way, ...onward(state, [start, ...way])]] : []
  }).sort((a, b) => b.length - a.length)
  const route = routes[0]
  if (!route || route.length < 2) return []
  const start = route[0]!
  return closes(path, route) && state !== start ? [...route.slice(1), start] : route
}

function closes(path: Path, route: readonly string[]) {
  const start = route[0]
  return path.moves.some(move => move.back && move.from === route.at(-1) && move.to === start && path.moves.every(other => other === move || !other.back || other.to !== start))
}

export function roundOf(path: Path | null, state: string): "" | "resting" | "closing" {
  if (!path || !state) return ""
  const start = path.starts.find(from => closes(path, walked(path, from)))
  return !start ? "" : state === start ? "resting" : walked(path, state).at(-2) === state ? "closing" : ""
}

export const onMainPath = (path: Path, state: string) => path.starts.some(start => walked(path, start).includes(state))

const reached = ["completed", "resting"]

export const goalTold = (outcomes: Readonly<Record<string, string>>) => Object.values(outcomes).some(outcome => reached.includes(outcome))

export function movesForward(path: Path, outcomes: Readonly<Record<string, string>>, state: string, to: string): boolean {
  const move = path.moves.find(item => item.from === state && item.to === to)
  if (!move || outcomes[state]) return false
  const ends = [...new Set([...path.moves.map(item => item.to), ...Object.keys(outcomes)])].filter(end => outcomes[end] || !path.moves.some(item => item.from === end))
  const told = goalTold(outcomes), untold = ends.filter(end => !outcomes[end])
  const far = (end: string, seen: readonly string[]): number => Math.max(path.starts.includes(end) ? 0 : -Infinity, ...path.moves.flatMap(item => item.to === end && !item.back && !seen.includes(item.from) ? [1 + far(item.from, [...seen, item.from])] : []))
  const asked = (end: string) => Math.max(...path.moves.flatMap(item => item.to === end ? [item.weight] : []), 0)
  const beaten = (end: string) => untold.some(other => far(other, [other]) > far(end, [end]) || far(other, [other]) === far(end, [end]) && asked(other) > asked(end))
  const good = new Set(ends.filter(end => outcomes[end] ? reached.includes(outcomes[end]!) : !(told && !onMainPath(path, end)) && !beaten(end)))
  const leads = (from: string, seen: readonly string[]): boolean => good.has(from) || path.moves.some(item => item.from === from && !item.back && !seen.includes(item.to) && leads(item.to, [...seen, item.to]))
  const route = walked(path, state), round = roundOf(path, state) || path.starts.some(start => roundOf(path, start) === "resting")
  if (!move.back) return leads(to, [state, to]) || !!round && !path.starts.includes(state) && !outcomes[to] && route[route.indexOf(state) + 1] === to
  return roundOf(path, state) === "closing" || !path.moves.some(item => item.from === state && !item.back && leads(item.to, [state, item.to])) && leads(to, [state, to])
}
