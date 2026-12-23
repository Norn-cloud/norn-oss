import { programOf, type Program, type Slot } from "./generated-people.ts"
import { rowSources, type RowSource } from "./item-rows.ts"
import { limitsOf, sameSum, savedValue, type RuleLimit, type SavedValue, type Sum } from "./rule-limits.ts"

const dict = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value)
const text = (value: unknown) => typeof value === "string" ? value : ""
const list = (value: unknown) => (Array.isArray(value) ? value : []).filter(dict)

export type Place = { binding: string; property: string }
export type Written = Place & { type: string; slot: Slot }
export type Need = Place & { other: Place | null; value: string | number | boolean | null; not: boolean; any?: string[] }
export type Mine = Place & { refusal: string }
export type ApartPlace = Place & { code?: string }
export type Opening = Place & { after: boolean }
export type Late = { type: string; flag: string; done: string; due: string }
export type RuleReads = { code: string; inputs: string[]; bindings: string[] }
function spotIn(program: Program, side: unknown, given: Slot): { key: string; place: Place & { by: string } } | null {
  const choice = program.ops.get(side as number), chosen = choice?.kind === "if" && dict(choice.then) ? program.ops.get(choice.then.result as number) : undefined
  const found = chosen?.kind === "unwrap" ? program.ops.get(chosen.value as number) : undefined, query = found?.kind === "list-query" && dict(found.query) && found.query.kind === "at" ? found.query : undefined
  const held = query && program.slot(found!.list), key = query && program.slot(query.index)
  return held?.kind === "field" && key?.kind === "input" && given?.kind === "input" && given.key !== key.key ? { key: key.key, place: { binding: held.binding, property: held.property, by: given.key } } : null
}

export type ActionEvidence = { reads: RuleReads[]; needs: Need[]; writes: Written[]; limits: RuleLimit[]; saved: SavedValue[]; apart: ApartPlace[]; mine: Mine[]; opens: Opening[]; orders: { first: string; last: string }[]; differences: { left: Place; right: Place }[]; lates: Late[]; exact: Map<string, Place>; floor: Map<string, Place & { above: boolean }>; spots: Map<string, Place & { by: string }>; rows: Map<string, RowSource> }
export type InputEvidence = { actions: Map<string, ActionEvidence>; same: Map<string, Set<string>> }

const literal = (op: Record<string, unknown> | undefined) => {
  const value = op?.kind === "const" && dict(op.value) ? op.value.value : undefined
  return typeof value === "string" || typeof value === "number" || typeof value === "boolean" ? value : undefined
}

function anyOf(id: unknown, program: Program): (Place & { any: string[] }) | null {
  const op = program.ops.get(id as number)
  if (op?.kind !== "bin") return null
  if (op.fun === "and") {
    const left = anyOf(op.lhs, program), right = anyOf(op.rhs, program)
    return left && right && left.binding === right.binding && left.property === right.property ? { ...left, any: [...left.any, ...right.any] } : null
  }
  const left = program.slot(op.lhs), right = program.slot(op.rhs), field = left?.kind === "field" ? left : right?.kind === "field" ? right : null
  const value = literal(program.ops.get(op.lhs as number)) ?? literal(program.ops.get(op.rhs as number))
  return op.fun === "ne" && field && typeof value === "string" ? { binding: field.binding, property: field.property, any: [value] } : null
}

function personal(program: Program, id: unknown): boolean {
  const op = program.ops.get(id as number)
  if (op?.kind !== "bin") return false
  if (op.fun === "or") return personal(program, op.lhs) && personal(program, op.rhs)
  return op.fun === "eq" && [op.lhs, op.rhs].some(side => program.slot(side)?.kind === "actor")
}

const flipped: Record<string, string> = { le: "ge", lt: "gt", ge: "le", gt: "lt" }

function workedOn(program: Program, op: Record<string, unknown>): Place | null {
  const held = program.slot(op.list), step = dict(op.step) ? program.ops.get(op.step.result as number) : undefined
  if (held?.kind !== "field" || literal(program.ops.get(op.init as number)) !== false || step?.kind !== "bin" || step.fun !== "or") return null
  const same = step.lhs === op.acc ? step.rhs : step.rhs === op.acc ? step.lhs : undefined, match = program.ops.get(same as number)
  if (match?.kind !== "bin" || match.fun !== "eq") return null
  const other = match.lhs === op.elem ? match.rhs : match.rhs === op.elem ? match.lhs : undefined
  return program.slot(other)?.kind === "actor" ? { binding: held.binding, property: held.property } : null
}

function lateIn(program: Program | null, held: (slot: Slot) => string | undefined): { done: string; due: string } | null {
  const op = program?.ops.get(program.result)
  if (!program || op?.kind !== "bin" || (op.fun !== "gt" && op.fun !== "lt")) return null
  const known = (id: unknown): Slot => {
    const step = typeof id === "number" ? program.ops.get(id) : undefined
    return program.slot(id) ?? (step?.kind === "unwrap" ? program.slot(step.value) : step?.kind === "if" && dict(step.then) ? known(step.then.result) : null)
  }
  const [done, due] = (op.fun === "gt" ? [op.lhs, op.rhs] : [op.rhs, op.lhs]).map(id => held(known(id)))
  return done && due && done !== due ? { done, due } : null
}

export function inputEvidence(artifacts: readonly Record<string, unknown>[]): InputEvidence {
  const actions = new Map<string, ActionEvidence>()
  const same = new Map<string, Set<string>>()
  const invariants = new Map(artifacts.flatMap(({ kind, payload }) => {
    const type = kind === "entity" && dict(payload) && dict(payload.objectType) ? payload.objectType : undefined
    const ext = type && dict((payload as Record<string, unknown>).extensions) ? ((payload as Record<string, unknown>).extensions as Record<string, unknown>)["norn.v2/1.0.0"] : undefined
    return type && dict(ext) && dict(ext.object) ? [[text(ext.object.name), list(type.invariants).map(item => item.rule)] as const] : []
  }))
  const join = (a: string, b: string) => {
    if (a.slice(0, a.lastIndexOf(".")) === b.slice(0, b.lastIndexOf("."))) return
    for (const [from, to] of [[a, b], [b, a]] as const) same.set(from, (same.get(from) ?? new Set()).add(to))
  }
  for (const artifact of artifacts) {
    if (artifact.kind !== "action") continue
    const payload = dict(artifact.payload) ? artifact.payload : {}
    const extensions = dict(payload.extensions) ? payload.extensions : {}
    const ext = extensions["norn.v2/1.0.0"]
    const action = dict(ext) && dict(ext.action) ? ext.action : undefined
    const contract = action && dict(action.contract) ? action.contract : undefined
    const id = text(contract?.actionId) || text(payload.actionId)
    if (!action || !contract || !id) continue
    const types = new Map(list(contract.bindings).map(binding => [text(binding.name), text(binding.objectType)]))
    const found: ActionEvidence = { reads: [], needs: [], writes: [], limits: [], saved: [], apart: [], mine: [], opens: [], orders: [], differences: [], lates: [], exact: new Map(), floor: new Map(), spots: new Map(), rows: rowSources(action, type => invariants.get(type) ?? [], types) }
    for (const condition of list(action.preconditions)) {
      found.limits.push(...limitsOf(text(condition.refusal), condition.rule, types))
      const program = programOf(condition.rule, types)
      if (!program) continue
      const slots = [...program.ops.keys()].map(program.slot)
      found.reads.push({ code: text(condition.refusal), inputs: [...new Set(slots.flatMap(slot => slot?.kind === "input" ? [slot.key] : []))],
        bindings: [...new Set([...program.ops.values()].flatMap(op => op.kind === "read" && dict(op.path) && types.has(text(op.path.alias)) ? [text(op.path.alias)] : []))] })
      const pending = [program.result], seen = new Set<unknown>()
      while (pending.length) {
        const step = pending.pop()!
        const op = seen.has(step) ? undefined : program.ops.get(step)
        seen.add(step)
        const listed = op?.kind === "fold" ? workedOn(program, op) : null
        if (listed) found.apart.push(step === program.result ? { ...listed, code: text(condition.refusal) } : listed)
        if (op?.kind !== "bin") continue
        if (op.fun === "or") { pending.push(op.lhs as number, op.rhs as number); continue }
        const several = op.fun === "and" ? anyOf(step, program) : null
        if (several) found.needs.push({ ...several, other: null, value: null, not: false })
        const left = program.slot(op.lhs), right = program.slot(op.rhs)
        const spot = op.fun === "ne" ? spotIn(program, op.lhs, right) ?? spotIn(program, op.rhs, left) : null
        if (spot) found.spots.set(spot.key, spot.place)
        if (op.fun === "ne" && left?.kind === "field" && right?.kind === "field") join(left.key, right.key)
        const place = (slot: Slot) => slot?.kind === "field" ? { binding: slot.binding, property: slot.property } : null
        const actor = left?.kind === "actor" ? place(right) : right?.kind === "actor" ? place(left) : null
        if (op.fun === "eq" && actor) found.apart.push(personal(program, program.result) ? { ...actor, code: text(condition.refusal) } : actor)
        if (op.fun === "ne" && actor) found.mine.push({ ...actor, refusal: text(condition.refusal) })
        const at = place(left) ?? place(right), other = place(left) && place(right), value = literal(program.ops.get(op.lhs as number)) ?? literal(program.ops.get(op.rhs as number))
        if (at && ((op.fun === "ne" && other) || (["ne", "eq"].includes(text(op.fun)) && value !== undefined)))
          found.needs.push({ ...at, other: other || null, value: other ? null : value ?? null, not: op.fun === "eq" })
        if (left?.kind === "input" && right?.kind === "input" && op.fun !== "ne" && op.fun !== "eq")
          found.orders.push(op.fun === "lt" || op.fun === "le" ? { first: right.key, last: left.key } : { first: left.key, last: right.key })
        const input = left?.kind === "input" ? left : right?.kind === "input" ? right : undefined
        const field = left?.kind === "field" ? left : right?.kind === "field" ? right : undefined
        if (!input || !field) continue
        const pinned = { binding: field.binding, property: field.property }
        const fun = input === left ? text(op.fun) : flipped[text(op.fun)] ?? text(op.fun)
        if (input.key === "__norn_today" && (fun === "lt" || fun === "le")) found.opens.push({ ...pinned, after: fun === "le" })
        if (fun === "ne") found.exact.set(input.key, pinned)
        else if (fun === "le" || fun === "lt") found.floor.set(input.key, { ...pinned, above: fun === "le" })
      }
    }
    const sums: { type: string; property: string; sum: Sum | null }[] = []
    for (const write of list(action.writes)) {
      const program = programOf(write.rule, types)
      const written = { binding: text(write.binding), type: text(write.objectType), property: text(write.property), slot: program?.slot(program.result) ?? null }
      found.writes.push(written)
      const { saved, sum } = savedValue(written.binding, written.property, write.rule, types)
      found.saved.push(sum ? { ...saved, sum } : saved)
      if (sum && "op" in sum && sum.op === "sub" && "binding" in sum.left && "binding" in sum.right) found.differences.push({ left: sum.left, right: sum.right })
      sums.push({ type: written.type, property: written.property, sum })
      if (written.slot?.kind === "field") join(written.type + "." + written.property, written.slot.key)
    }
    for (const write of list(action.writes)) {
      const late = lateIn(programOf(write.rule, types), slot => slot?.kind === "field" ? slot.type === text(write.objectType) ? slot.property : undefined
        : slot?.kind === "input" ? found.writes.find(item => item.binding === text(write.binding) && item.slot?.kind === "input" && item.slot.key === slot.key)?.property : undefined)
      if (late) found.lates.push({ type: text(write.objectType), flag: text(write.property), ...late })
    }
    for (const limit of found.limits) {
      if (limit.held) continue
      const { value, bound } = limit
      const same = sums.find(item => sameSum(item.sum, value)) ?? ("input" in value && "value" in bound && typeof bound.value === "string"
        ? found.writes.find(item => item.slot?.kind === "input" && item.slot.key === value.input) : undefined)
      if (same) limit.field = { type: same.type, property: same.property }
    }
    actions.set(id, found)
  }
  return { actions, same }
}
