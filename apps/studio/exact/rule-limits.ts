import { programOf, type Program, type Slot } from "./generated-people.ts"

type Dict = Record<string, unknown>
export type Leaf = { input: string } | { binding: string; property: string } | { value: number }
export type Sum = Leaf | { op: "add" | "sub" | "mul"; left: Sum; right: Sum }
export type RuleLimit = { code: string; value: Sum; bound: Sum; shift: -1 | 0 | 1; most: boolean; field: { type: string; property: string } | null }
export type SavedValue = { binding: string; property: string; input: string; value: string | number | boolean | null; calculated: boolean; sum?: Sum }
export type LimitText = { kind: string; name: string; value: string; bound: string; field: string; pass: string }
export type ChangeText = { key: string; label: string; before: string; after: string }
export type Values = (binding: string) => Readonly<Dict> | undefined

const compared = { gt: [true, 0], ge: [true, -1], lt: [false, 0], le: [false, 1] } as const
const opposite = { gt: "le", ge: "lt", lt: "ge", le: "gt" } as const
type Compare = keyof typeof compared
const isCompare = (fun: unknown): fun is Compare => typeof fun === "string" && Object.hasOwn(compared, fun)

const dict = (value: unknown): value is Dict => !!value && typeof value === "object" && !Array.isArray(value)
const constant = (op: Dict | undefined) => op?.kind === "const" && dict(op.value) ? op.value.value : undefined

function sumOf(program: Program, id: unknown, depth = 0): Sum | null {
  const op = typeof id === "number" ? program.ops.get(id) : undefined
  if (!op || depth > 12) return null
  const slot = program.slot(id)
  if (slot?.kind === "input") return { input: slot.key }
  if (slot?.kind === "field") return { binding: slot.binding, property: slot.property }
  const value = constant(op)
  if (typeof value === "number" && Number.isSafeInteger(value)) return { value }
  if (op.kind !== "bin" || (op.fun !== "add" && op.fun !== "sub" && op.fun !== "mul")) return null
  const left = sumOf(program, op.lhs, depth + 1), right = sumOf(program, op.rhs, depth + 1)
  return left && right ? { op: op.fun, left, right } : null
}

export const leaves = (sum: Sum): Leaf[] => "op" in sum ? [...leaves(sum.left), ...leaves(sum.right)] : [sum]
const typed = (sum: Sum) => leaves(sum).some(leaf => "input" in leaf)

export function limitsOf(code: string, rule: unknown, types: ReadonlyMap<string, string>): RuleLimit[] {
  const program = programOf(rule, types)
  if (!program || !code) return []
  const found: RuleLimit[] = []
  const visit = (id: unknown, refuses: boolean, depth: number) => {
    const op = typeof id === "number" ? program.ops.get(id) : undefined
    if (!op || depth > 12) return
    if (op.kind === "un" && op.fun === "not") return visit(op.arg, !refuses, depth + 1)
    if (op.kind !== "bin") return
    if (op.fun === (refuses ? "or" : "and")) { visit(op.lhs, refuses, depth + 1); visit(op.rhs, refuses, depth + 1); return }
    if (op.fun === "and" || op.fun === "or") {
      const idle = op.fun === "and"
      if (constant(program.ops.get(op.lhs as number)) === idle) visit(op.rhs, refuses, depth + 1)
      else if (constant(program.ops.get(op.rhs as number)) === idle) visit(op.lhs, refuses, depth + 1)
      return
    }
    if (!isCompare(op.fun)) return
    const value = sumOf(program, op.lhs), bound = sumOf(program, op.rhs)
    if (!value || !bound) return
    const [most, shift] = compared[refuses ? op.fun : opposite[op.fun]]
    if (typed(value)) found.push({ code, value, bound, most, shift, field: null })
    else if (typed(bound)) found.push({ code, value: bound, bound: value, most: !most, shift: shift === 0 ? 0 : shift === 1 ? -1 : 1, field: null })
  }
  visit(program.result, true, 0)
  return found
}

export type FieldRule = { op: "add" | "sub" | "mul"; left: string; right: string }
export type SavingAction = { id: string; saved: readonly SavedValue[]; makes: readonly SavedValue[]; bindings: readonly { name: string; objectType: string }[] }

const terms = (rule: Pick<FieldRule, "op" | "left" | "right">) => rule.op + ":" + (rule.op === "sub" ? [rule.left, rule.right] : [rule.left, rule.right].sort()).join("|")

export const unchanged = ({ binding, property, sum }: SavedValue) => !!sum && "binding" in sum && sum.binding === binding && sum.property === property

export function fieldRule(actions: readonly SavingAction[], type: string, field: string): FieldRule | undefined {
  const saves = actions.flatMap(action => action.bindings.filter(binding => binding.objectType === type).map(({ name }) => ({ name,
    saved: [...action.saved, ...action.makes].filter(item => item.binding === name && !unchanged(item)) })))
  const rules = saves.flatMap(({ name, saved }) => {
    const own = saved.find(item => item.property === field)
    if (!own) return []
    if (!own.sum || !("op" in own.sum)) return [undefined]
    const [left, right] = [own.sum.left, own.sum.right].map(leaf => "input" in leaf ? saved.find(item => item.input === leaf.input)?.property
      : "binding" in leaf && leaf.binding === name && !saved.some(item => item.property === leaf.property) ? leaf.property : undefined)
    return [left && right && left !== field && right !== field ? { op: own.sum.op, left, right } : undefined]
  })
  const [first] = rules
  if (!first || rules.some(rule => !rule || terms(rule) !== terms(first))) return undefined
  if (saves.some(({ saved }) => saved.some(item => item.property === first.left || item.property === first.right) && !saved.some(item => item.property === field))) return undefined
  return first
}

type Exact = { units: bigint; scale: number }
const zero: Exact = { units: 0n, scale: 0 }

function exact(value: unknown): Exact | undefined {
  if (typeof value === "number" ? !Number.isSafeInteger(value) : typeof value !== "string") return undefined
  const parts = /^(-?\d{1,30})(?:\.(\d{1,12}))?$/.exec(String(value))
  return parts ? { units: BigInt(parts[1]! + (parts[2] ?? "")), scale: parts[2]?.length ?? 0 } : undefined
}

const at = ({ units, scale }: Exact, wanted: number) => units * 10n ** BigInt(wanted - scale)
const same = (a: Exact | undefined, b: Exact | undefined) => !!a && !!b && at(a, Math.max(a.scale, b.scale)) === at(b, Math.max(a.scale, b.scale))

function worked(op: FieldRule["op"], left: Exact, right: Exact): Exact {
  if (op === "mul") return { units: left.units * right.units, scale: left.scale + right.scale }
  const scale = Math.max(left.scale, right.scale), [a, b] = [at(left, scale), at(right, scale)]
  return { units: op === "add" ? a + b : a - b, scale }
}

export type AddedRule = { action: string; type: string; property: string; when: { property: string; is: string } | null }
type AddingAction = SavingAction & { moves: readonly { binding: string; property: string; to: string }[] }

export function addedRule(actions: readonly AddingAction[], type: string, field: string): AddedRule | undefined {
  const rules = actions.flatMap(action => action.bindings.filter(binding => binding.objectType === type).flatMap(({ name }): (AddedRule | undefined)[] => {
    const own = [...action.saved, ...action.makes].find(item => item.binding === name && item.property === field)
    if (!own || unchanged(own) || (action.makes.includes(own) && same(exact(own.value), zero))) return []
    if (!own.sum || !("op" in own.sum) || own.sum.op !== "add") return [undefined]
    const { left, right } = own.sum, kept = (leaf: Sum) => "binding" in leaf && leaf.binding === name && leaf.property === field
    const added = kept(left) ? right : kept(right) ? left : undefined
    const from = added && "binding" in added && added.binding !== name ? action.bindings.find(binding => binding.name === added.binding) : undefined
    const move = from && action.moves.find(item => item.binding === from.name)
    return [from && added && "property" in added ? { action: action.id, type: from.objectType, property: added.property, when: move ? { property: move.property, is: move.to } : null } : undefined]
  }))
  return rules.length === 1 ? rules[0] : undefined
}

export function addsUp(value: unknown, parts: readonly unknown[]): boolean {
  return same(exact(value), parts.map(exact).reduce((sum, part) => sum && part && worked("add", sum, part), zero))
}

export function followsRule(rule: FieldRule, field: string, values: Readonly<Dict>): boolean {
  const [left, right] = [exact(values[rule.left]), exact(values[rule.right])]
  return same(exact(values[field]), left && right && worked(rule.op, left, right))
}

export function savedValue(binding: string, property: string, rule: unknown, types: ReadonlyMap<string, string>): { saved: SavedValue; sum: Sum | null } {
  const program = programOf(rule, types)
  const slot: Slot = program?.slot(program.result) ?? null
  const value = program ? constant(program.ops.get(program.result)) : undefined
  const fixed = typeof value === "string" || typeof value === "number" || typeof value === "boolean" ? value : null
  const input = slot?.kind === "input" ? slot.key : ""
  return { saved: { binding, property, input, value: fixed, calculated: !input && fixed === null }, sum: program && !input && fixed === null ? sumOf(program, program.result) : null }
}

const isDay = (value: unknown): value is string => typeof value === "string" && /^\d{4}-\d\d-\d\d$/.test(value)
const leafValue = (leaf: Leaf, input: Readonly<Dict>, held: Values) => "value" in leaf ? leaf.value : "input" in leaf ? input[leaf.input] : held(leaf.binding)?.[leaf.property]

function total(sum: Sum, input: Readonly<Dict>, held: Values, swap?: { key: string; value: bigint }): bigint | undefined {
  if (!("op" in sum)) {
    if (swap && "input" in sum && sum.input === swap.key) return swap.value
    const value = leafValue(sum, input, held)
    return typeof value === "number" && Number.isSafeInteger(value) ? BigInt(value) : typeof value === "string" && /^-?\d{1,18}$/.test(value) ? BigInt(value) : undefined
  }
  const left = total(sum.left, input, held, swap), right = total(sum.right, input, held, swap)
  if (left === undefined || right === undefined) return undefined
  return sum.op === "add" ? left + right : sum.op === "sub" ? left - right : left * right
}

const floor = (a: bigint, b: bigint) => { const q = a / b; return a % b !== 0n && (a < 0n) !== (b < 0n) ? q - 1n : q }

function passing(limit: RuleLimit, key: string, input: Readonly<Dict>, held: Values) {
  const over = (value: bigint) => {
    const left = total(limit.value, input, held, { key, value }), right = total(limit.bound, input, held, { key, value })
    return left === undefined || right === undefined ? undefined : left - right - BigInt(limit.shift)
  }
  const base = over(0n), next = over(1n)
  if (base === undefined || next === undefined || next === base) return undefined
  const slope = next - base, rising = slope > 0n === limit.most
  return { value: rising ? floor(-base, slope) : -floor(base, slope), most: rising }
}

export type Broken = { kind: "most" | "least" | "latest" | "earliest"; value: bigint | string; bound: bigint | string; pass: { input: string; value: bigint; most: boolean } | null }

export function brokenLimit(limit: RuleLimit, input: Readonly<Dict>, held: Values, preferred: readonly string[], range: (key: string) => { lo: bigint; hi: bigint } | undefined): Broken | null {
  if (!("op" in limit.value) && !("op" in limit.bound)) {
    const value = leafValue(limit.value, input, held), bound = leafValue(limit.bound, input, held)
    if (isDay(value) && isDay(bound))
      return limit.shift === 0 && (limit.most ? value > bound : value < bound) ? { kind: limit.most ? "latest" : "earliest", value, bound, pass: null } : null
  }
  const value = total(limit.value, input, held), against = total(limit.bound, input, held)
  if (value === undefined || against === undefined) return null
  const bound = against + BigInt(limit.shift)
  if (limit.most ? value <= bound : value >= bound) return null
  const kind = limit.most ? "most" : "least"
  if (!("op" in limit.value)) return { kind, value, bound, pass: null }
  const used = [...leaves(limit.value), ...leaves(limit.bound)].flatMap(leaf => "input" in leaf ? [leaf.input] : [])
  const single = [...new Set(used)].filter(key => used.filter(other => other === key).length === 1)
  for (const key of [...preferred.filter(item => single.includes(item)), ...single.filter(item => !preferred.includes(item))]) {
    const pass = passing(limit, key, input, held), allowed = range(key)
    if (pass && allowed && pass.value >= allowed.lo && pass.value <= allowed.hi) return { kind, value, bound, pass: { input: key, ...pass } }
  }
  return { kind, value, bound, pass: null }
}

export const sameSum = (a: Sum | null, b: Sum) => !!a && JSON.stringify(a) === JSON.stringify(b)
