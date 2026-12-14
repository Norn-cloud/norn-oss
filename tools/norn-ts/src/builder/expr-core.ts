/**
 * Typed `CoreProgram` lowering for TypeScript builder `Expr` ASTs.
 *
 * Mirrors `crates/norn-authoring/src/compiler/expr_render.rs` and
 * `zen_parser.rs` so TS builder lowering produces byte-identical
 * `CoreProgram` wire IR with zero ZEN text rendering.
 */
import { Effect } from "effect"
import type { CoreRounding, CoreType } from "../v2/core-wire.ts"
import {
  type CoreWireBinOp,
  type CoreWireBlock,
  type CoreWireLet,
  type CoreWireOp,
  type CoreWireProgram,
  type CoreWireScaledOp,
  type CoreWireScaledProfile,
  DEFAULT_LIST_MAX_LEN,
  DEFAULT_TEXT_MAX_BYTES,
  I64_MAX_TEXT,
  I64_MIN_TEXT,
  coreEmptyList,
} from "./core-program.ts"
import { type Expr, type ExprError, type Scope, bindingOf, exprFail } from "./expr.ts"
import type { ValueSchema } from "./schema.ts"

const MAX_LOWER_DEPTH = 64
const MAX_DECIMAL_SCALE = 28
const MAX_MANTISSA = "79228162514264337593543950335"
const DEFAULT_NUMBER_SCALE = 6
const DAYS_BETWEEN_MIN = -3_652_058
const DAYS_BETWEEN_MAX = 3_652_058
const SECONDS_BETWEEN_SCALE = 9

const utf8Bytes = (s: string): number => new TextEncoder().encode(s).length

function widestDecimal(scale: number): { readonly scale: number; readonly lo: string; readonly hi: string } {
  const clamped = Math.min(Math.max(0, Math.trunc(scale)), MAX_DECIMAL_SCALE)
  const split = MAX_MANTISSA.length - clamped
  const whole = MAX_MANTISSA.slice(0, split)
  const frac = MAX_MANTISSA.slice(split)
  const hi = frac.length === 0 ? whole : `${whole}.${frac}`
  return { scale: clamped, lo: `-${hi}`, hi }
}

function untypedNone(): CoreType {
  return { kind: "option", inner: { kind: "text", maxBytes: 0 } }
}

/** Converts a closed authoring `ValueSchema` into its refined `CoreType`. */
export function valueSchemaToCoreType(schema: ValueSchema): CoreType {
  if (Array.isArray(schema.type)) {
    const innerType = schema.type.find((t) => t !== "null")
    if (!innerType) return untypedNone()
    const inner = valueSchemaToCoreType({ ...schema, type: innerType } as ValueSchema)
    return inner.kind === "option" ? inner : { kind: "option", inner }
  }
  switch (schema.type) {
    case "boolean":
      return { kind: "bool" }
    case "integer":
      return { kind: "int", lo: I64_MIN_TEXT, hi: I64_MAX_TEXT }
    case "number": {
      const nt = (schema as { nornType?: { scale?: number; rounding?: CoreRounding; unit?: { system: "ucum" | "qudt"; code: string } } }).nornType
      if (nt && typeof nt.scale === "number") {
        const base = widestDecimal(nt.scale)
        const amount = nt.rounding ? { ...base, rounding: nt.rounding } : base
        return nt.unit ? { kind: "quantity", amount, unit: nt.unit } : { kind: "decimal", ...amount }
      }
      return { kind: "decimal", ...widestDecimal(DEFAULT_NUMBER_SCALE) }
    }
    case "string":
      if (schema.enum && schema.enum.length > 0) return { kind: "enum", values: [...new Set(schema.enum)].sort() }
      return { kind: "text", maxBytes: DEFAULT_TEXT_MAX_BYTES }
    case "null":
      return untypedNone()
    case "array":
      return { kind: "list", elem: valueSchemaToCoreType(schema.items), maxLen: DEFAULT_LIST_MAX_LEN }
    case "object": {
      const required = new Set(schema.required ?? [])
      const members: Record<string, CoreType> = {}
      for (const [k, prop] of Object.entries(schema.properties)) {
        let ty = valueSchemaToCoreType(prop)
        if (!required.has(k) && ty.kind !== "option") ty = { kind: "option", inner: ty }
        members[k] = ty
      }
      return { kind: "record", members }
    }
    default:
      return { kind: "json-ext" }
  }
}

type Lowered = readonly [number, CoreType]

function parseDecimalLiteral(text: string): Effect.Effect<readonly [number, string], ExprError> {
  const trimmed = text.trim()
  const malformed = exprFail("NORN-FLOW-EXPRESSION", `numeric literal ${JSON.stringify(text)} is not a canonical exact decimal`)
  if (!trimmed || /e/i.test(trimmed)) return malformed
  const unsigned = trimmed.startsWith("-") ? trimmed.slice(1) : trimmed
  const parts = unsigned.split(".")
  if (parts.length === 1 && /^\d+$/.test(parts[0]!)) return Effect.succeed([0, trimmed])
  if (parts.length === 2 && /^\d+$/.test(parts[0]!) && /^\d+$/.test(parts[1]!)) {
    return parts[1]!.length > MAX_DECIMAL_SCALE ? exprFail("NORN-FLOW-TYPE", "decimal literal exceeds scale 28") : Effect.succeed([parts[1]!.length, trimmed])
  }
  return malformed
}

function joinCoreTypes(a: CoreType, b: CoreType): CoreType | undefined {
  if (JSON.stringify(a) === JSON.stringify(b)) return a
  if (a.kind === "int" && b.kind === "int") return { kind: "int", lo: I64_MIN_TEXT, hi: I64_MAX_TEXT }
  if (a.kind === "text" && b.kind === "text") return { kind: "text", maxBytes: Math.max(a.maxBytes, b.maxBytes) }
  if (a.kind === "enum" && b.kind === "enum") return { kind: "enum", values: [...new Set([...a.values, ...b.values])].sort() }
  if (a.kind === "enum" && b.kind === "text") return { kind: "text", maxBytes: Math.max(b.maxBytes, ...a.values.map(utf8Bytes)) }
  if (a.kind === "text" && b.kind === "enum") return { kind: "text", maxBytes: Math.max(a.maxBytes, ...b.values.map(utf8Bytes)) }
  if (a.kind === "decimal" && b.kind === "decimal" && a.scale === b.scale) return { kind: "decimal", ...widestDecimal(a.scale) }
  if (a.kind === "option" && b.kind === "option") {
    const inner = joinCoreTypes(a.inner, b.inner)
    return inner ? { kind: "option", inner } : undefined
  }
  if (a.kind === "option") {
    const inner = joinCoreTypes(a.inner, b)
    return inner ? { kind: "option", inner } : undefined
  }
  if (b.kind === "option") {
    const inner = joinCoreTypes(a, b.inner)
    return inner ? { kind: "option", inner } : undefined
  }
  if (a.kind === "list" && b.kind === "list") {
    const elem = joinCoreTypes(a.elem, b.elem)
    return elem ? { kind: "list", elem, maxLen: Math.max(a.maxLen, b.maxLen) } : undefined
  }
  if (a.kind === "record" && b.kind === "record") {
    const keysA = Object.keys(a.members).sort(), keysB = Object.keys(b.members).sort()
    if (keysA.length !== keysB.length || keysA.some((k, i) => k !== keysB[i])) return undefined
    const members: Record<string, CoreType> = {}
    for (const k of keysA) {
      const m = joinCoreTypes(a.members[k]!, b.members[k]!)
      if (!m) return undefined
      members[k] = m
    }
    return { kind: "record", members }
  }
  return undefined
}

function alignedLiteral(entry: CoreWireLet, hint: CoreType): CoreWireLet | undefined {
  if (hint.kind === "decimal" && entry.op.kind === "const" && entry.op.value.kind === "int") {
    const { scale } = hint
    const raw = String(entry.op.value.value)
    const value = scale === 0 ? raw : `${raw}.${"0".repeat(scale)}`
    return { id: entry.id, ty: { kind: "decimal", scale, lo: value, hi: value }, op: { kind: "const", value: { kind: "decimal", value } } }
  }
  if (hint.kind !== "enum" || entry.op.kind !== "const" || entry.op.value.kind !== "text") return undefined
  const { value } = entry.op.value
  if (!hint.values.includes(value)) return undefined
  return { id: entry.id, ty: { kind: "enum", values: [value] }, op: { kind: "const", value: { kind: "enum", value } } }
}

class CoreLowerer {
  private lets: CoreWireLet[] = []
  private next = 0
  private readonly binders: Array<{ readonly id: number; readonly valId: number; readonly ty: CoreType }> = []
  private readonly scaled: CoreWireScaledProfile | undefined

  constructor(scaled?: CoreWireScaledProfile) {
    this.scaled = scaled
  }

  private fresh(): number {
    const id = this.next
    this.next += 1
    return id
  }

  private bind(ty: CoreType, op: CoreWireOp): Lowered {
    const id = this.fresh()
    this.lets.push({ id, ty, op })
    return [id, ty]
  }

  private lowerBlock(expr: Expr, scope: Scope, depth: number): Effect.Effect<readonly [CoreWireBlock, CoreType], ExprError> {
    return Effect.gen({ self: this }, function* () {
      const outer = this.lets
      this.lets = []
      const [result, ty] = yield* this.lower(expr, scope, depth).pipe(Effect.onError(() => Effect.sync(() => { this.lets = outer })))
      const inner = this.lets
      this.lets = outer
      return [{ lets: inner, result }, ty] as const
    })
  }

  private branch(cond: number, yes: CoreWireBlock, a: CoreType, no: CoreWireBlock, b: CoreType): Effect.Effect<Lowered, ExprError> {
    let ty = joinCoreTypes(a, b) ?? a
    const promote = (x: CoreType, y: CoreType) => (x.kind === "enum" && y.kind === "text") || (x.kind === "decimal" && y.kind === "int")
    if (promote(a, b) || promote(b, a)) {
      const block = promote(a, b) ? no : yes
      const hint = promote(a, b) ? a : b
      const result = block.lets.find(l => l.id === block.result)
      const literal = result && alignedLiteral(result, hint)
      if (!literal) return exprFail("NORN-FLOW-TYPE", "branch requires a compatible literal from its declared domain")
      const typed = { ...block, lets: block.lets.map(l => l.id === block.result ? literal : l) }
      if (promote(a, b)) no = typed
      else yes = typed
      ty = joinCoreTypes(hint, literal.ty) ?? hint
    }
    const thenKey = "then" as const
    return Effect.succeed(this.bind(ty, { kind: "if", cond, [thenKey]: yes, otherwise: no }))
  }

  private constBoolBlock(value: boolean): CoreWireBlock {
    const result = this.fresh()
    return { lets: [{ id: result, ty: { kind: "bool" }, op: { kind: "const", value: { kind: "bool", value } } }], result }
  }

  lower(expr: Expr, scope: Scope, depth = 0): Effect.Effect<Lowered, ExprError> {
    return Effect.gen({ self: this }, function* () {
      if (depth > MAX_LOWER_DEPTH) return yield* exprFail("NORN-FLOW-UNBOUNDED", "expression nests deeper than the compiler bound")
      const next = depth + 1
      switch (expr._tag) {
        case "Literal": return yield* this.lowerLiteral(expr.value)
        case "Input": return yield* this.lowerInput(expr.name, expr.path, scope, next)
        case "Bound": return yield* this.lowerBound(expr.binder as number, expr.path)
        case "Not": {
          const [arg] = yield* this.lower(expr.operand, scope, next)
          return this.bind({ kind: "bool" }, { kind: "un", fun: "not", arg })
        }
        case "Logical": {
          const [lhs] = yield* this.lower(expr.left, scope, next)
          const thenKey = "then" as const
          if (expr.op === "and") {
            const [rhs] = yield* this.lowerBlock(expr.right, scope, next)
            return this.bind({ kind: "bool" }, { kind: "if", cond: lhs, [thenKey]: rhs, otherwise: this.constBoolBlock(false) })
          }
          const [rhs] = yield* this.lowerBlock(expr.right, scope, next)
          return this.bind({ kind: "bool" }, { kind: "if", cond: lhs, [thenKey]: this.constBoolBlock(true), otherwise: rhs })
        }
        case "Compare": return yield* this.lowerCompare(expr.op, expr.left, expr.right, scope, next)
        case "Binary": return yield* this.lowerBinary(expr.op, expr.left, expr.right, scope, next)
        case "Conditional": {
          const [cond] = yield* this.lower(expr.condition, scope, next)
          const [thenBlock, yesTy] = yield* this.lowerBlock(expr.yes, scope, next)
          const [elseBlock, noTy] = yield* this.lowerBlock(expr.no, scope, next)
          return yield* this.branch(cond, thenBlock, yesTy, elseBlock, noTy)
        }
        case "Coalesce": {
          const [valId, valTy] = yield* this.lower(expr.value, scope, next)
          if (valTy.kind !== "option") return [valId, valTy]
          const [isSome] = this.bind({ kind: "bool" }, { kind: "un", fun: "is-some", arg: valId })
          const outer = this.lets
          this.lets = []
          const [unwrapId, unwrapTy] = this.bind(valTy.inner, { kind: "unwrap", value: valId })
          const thenBlock: CoreWireBlock = { lets: this.lets, result: unwrapId }
          this.lets = outer
          const [elseBlock, fbTy] = yield* this.lowerBlock(expr.fallback, scope, next)
          return yield* this.branch(isSome, thenBlock, unwrapTy, elseBlock, fbTy)
        }
        case "Record": {
          const fields: Record<string, number> = {}
          const members: Record<string, CoreType> = {}
          for (const [key, val] of expr.fields) {
            const [id, ty] = yield* this.lower(val, scope, next)
            fields[key] = id
            members[key] = ty
          }
          return this.bind({ kind: "record", members }, { kind: "record", fields })
        }
        case "List": {
          if (expr.items.length === 0) return this.bind({ kind: "list", elem: { kind: "json-ext" }, maxLen: 0 }, { kind: "list", items: [] })
          const ids: number[] = []
          let elemTy: CoreType | undefined
          for (const item of expr.items) {
            const [id, ty] = yield* this.lower(item, scope, next)
            elemTy = elemTy ? (joinCoreTypes(elemTy, ty) ?? { kind: "json-ext" }) : ty
            ids.push(id)
          }
          return this.bind({ kind: "list", elem: elemTy!, maxLen: ids.length }, { kind: "list", items: ids })
        }
        case "Closure": return yield* this.lowerClosure(expr, scope, next)
        case "Call": return yield* this.lowerCall(expr, scope, next)
      }
    })
  }

  private lowerLiteral(val: string | number | boolean | null): Effect.Effect<Lowered, ExprError> {
    return Effect.gen({ self: this }, function* () {
      if (val === null) return this.bind(untypedNone(), { kind: "const", value: { kind: "none" } })
      if (typeof val === "boolean") return this.bind({ kind: "bool" }, { kind: "const", value: { kind: "bool", value: val } })
      if (typeof val === "string") return this.bind({ kind: "text", maxBytes: utf8Bytes(val) }, { kind: "const", value: { kind: "text", value: val } })
      if (Number.isInteger(val) && Number.isSafeInteger(val)) {
        return this.bind({ kind: "int", lo: val, hi: val }, { kind: "const", value: { kind: "int", value: val } })
      }
      const [scale, dec] = yield* parseDecimalLiteral(String(val))
      return this.bind({ kind: "decimal", scale, lo: dec, hi: dec }, { kind: "const", value: { kind: "decimal", value: dec } })
    })
  }

  private lowerInput(name: string, path: ReadonlyArray<string>, scope: Scope, depth: number): Effect.Effect<Lowered, ExprError> {
    return Effect.gen({ self: this }, function* () {
      const resolved = yield* bindingOf(scope.get(name), name, path)
      if (resolved.kind === "inline") return yield* this.lower(resolved.expr, resolved.scope, depth)
      const segments = resolved.segments
      const ty = valueSchemaToCoreType(resolved.schema)
      if (segments.length === 2 && (segments[0] === "actor" || segments[0] === "clock")) {
        const [root, field] = segments as [string, string]
        const [recId] = this.bind({ kind: "record", members: { [field]: ty } }, { kind: "read", path: { alias: "self", property: root } })
        return this.bind(ty, { kind: "field", record: recId, field })
      }
      if (segments.length === 2 && segments[0] === "settings") {
        return this.bind(ty, { kind: "read-setting", key: segments[1]! })
      }
      if (segments.length === 1) {
        return this.bind(ty, { kind: "read", path: { alias: "input", property: segments[0]! } })
      }
      if (segments.length >= 2) {
        const alias = segments[0]!
        const hops = segments.slice(1, -1)
        const property = segments[segments.length - 1]!
        return this.bind(ty, { kind: "read", path: hops.length > 0 ? { alias, hops, property } : { alias, property } })
      }
      return yield* exprFail("NORN-FLOW-EXPRESSION", "empty read path")
    })
  }

  private lowerBound(binder: number, path: ReadonlyArray<string>): Effect.Effect<Lowered, ExprError> {
    return Effect.gen({ self: this }, function* () {
      const entry = [...this.binders].reverse().find((b) => b.id === binder)
      if (!entry) return yield* exprFail("NORN-FLOW-EXPRESSION", "unbound closure variable")
      let id = entry.valId
      let ty = entry.ty
      for (const seg of path) {
        if (ty.kind !== "record" || !Object.hasOwn(ty.members, seg)) {
          return yield* exprFail("NORN-FLOW-SLICE", `closure record has no field ${JSON.stringify(seg)}`)
        }
        ;[id, ty] = this.bind(ty.members[seg]!, { kind: "field", record: id, field: seg })
      }
      return [id, ty]
    })
  }

  private lowerCompare(op: "==" | "!=" | "<" | "<=" | ">" | ">=", left: Expr, right: Expr, scope: Scope, depth: number): Effect.Effect<Lowered, ExprError> {
    return Effect.gen({ self: this }, function* () {
      if (op === "==" || op === "!=") {
        const target = right._tag === "Literal" && right.value === null ? left : left._tag === "Literal" && left.value === null ? right : undefined
        if (target) {
          const [valId, valTy] = yield* this.lower(target, scope, depth)
          if (valTy.kind === "option") {
            const [isSome] = this.bind({ kind: "bool" }, { kind: "un", fun: "is-some", arg: valId })
            return op === "!=" ? [isSome, { kind: "bool" }] : this.bind({ kind: "bool" }, { kind: "un", fun: "not", arg: isSome })
          }
        }
      }
      const [lhsId, lhsTy] = yield* this.lower(left, scope, depth)
      const [rhsId, rhsTy] = yield* this.lower(right, scope, depth)
      if ((op === "==" || op === "!=") && (lhsTy.kind === "option") !== (rhsTy.kind === "option")) {
        const [value, ty, other, otherTy] = lhsTy.kind === "option"
          ? [lhsId, lhsTy, rhsId, rhsTy] as const
          : [rhsId, rhsTy, lhsId, lhsTy] as const
        if (ty.kind === "option") {
          this.align(value, ty.inner, other, otherTy)
          const [cond] = this.bind({ kind: "bool" }, { kind: "un", fun: "is-some", arg: value })
          const lhs = this.fresh()
          const result = this.fresh()
          const yes: CoreWireBlock = { lets: [
            { id: lhs, ty: ty.inner, op: { kind: "unwrap", value } },
            { id: result, ty: { kind: "bool" }, op: { kind: "bin", fun: op === "==" ? "eq" : "ne", lhs, rhs: other } },
          ], result }
          const thenKey = "then" as const
          return this.bind({ kind: "bool" }, { kind: "if", cond, [thenKey]: yes, otherwise: this.constBoolBlock(op === "!=") })
        }
      }
      const [a, b] = this.align(lhsId, lhsTy, rhsId, rhsTy)
      const map: Record<typeof op, CoreWireBinOp> = { "==": "eq", "!=": "ne", "<": "lt", "<=": "le", ">": "gt", ">=": "ge" }
      return this.bind({ kind: "bool" }, { kind: "bin", fun: map[op], lhs: a[0], rhs: b[0] })
    })
  }

  private align(lhsId: number, lhsTy: CoreType, rhsId: number, rhsTy: CoreType): readonly [Lowered, Lowered] {
    const retype = (id: number, hint: CoreType): CoreType | undefined => {
      const idx = this.lets.findIndex((l) => l.id === id)
      if (idx < 0) return undefined
      const entry = alignedLiteral(this.lets[idx]!, hint)
      if (!entry) return undefined
      this.lets[idx] = entry
      return entry.ty
    }
    const r = retype(rhsId, lhsTy)
    if (r) return [[lhsId, lhsTy], [rhsId, r]]
    const l = retype(lhsId, rhsTy)
    if (l) return [[lhsId, l], [rhsId, rhsTy]]
    return [[lhsId, lhsTy], [rhsId, rhsTy]]
  }

  private lowerBinary(op: "+" | "-" | "*" | "/" | "%" | "in", left: Expr, right: Expr, scope: Scope, depth: number): Effect.Effect<Lowered, ExprError> {
    return Effect.gen({ self: this }, function* () {
      if (op === "in") {
        const [needleId, needleTy] = yield* this.lower(left, scope, depth)
        if (right._tag === "List") {
          if (right.items.length === 0) return this.bind({ kind: "bool" }, { kind: "const", value: { kind: "bool", value: false } })
          let acc: number | undefined
          for (const item of right.items) {
            const [candId, candTy] = yield* this.lower(item, scope, depth)
            const [a, b] = this.align(needleId, needleTy, candId, candTy)
            const [eq] = this.bind({ kind: "bool" }, { kind: "bin", fun: "eq", lhs: a[0], rhs: b[0] })
            acc = acc === undefined ? eq : this.bind({ kind: "bool" }, { kind: "bin", fun: "or", lhs: acc, rhs: eq })[0]
          }
          return [acc!, { kind: "bool" }]
        }
        return yield* exprFail("NORN-FLOW-TYPE", "membership requires a list")
      }
      if (op === "%") return yield* exprFail("NORN-FLOW-EXPRESSION", `${op} is not supported in typed CoreProgram`)
      if (op === "/") {
        if (!this.scaled) return yield* exprFail("NORN-FLOW-EXPRESSION", "/ requires explicit rounding in typed CoreProgram")
        const [lhsId, lhsTy] = yield* this.lower(left, scope, depth)
        const [rhsId, rhsTy] = yield* this.lower(right, scope, depth)
        if (!isNumericCoreTy(lhsTy) || !isNumericCoreTy(rhsTy)) {
          return yield* exprFail("NORN-FLOW-TYPE", "scaled division requires numeric operands")
        }
        return this.bind({ kind: "decimal", ...widestDecimal(this.scaled.scale) }, {
          kind: "scaled-binary",
          fun: "divide",
          lhs: lhsId,
          rhs: rhsId,
          scale: this.scaled.scale,
          rounding: this.scaled.rounding,
        })
      }
      const [lhsId, lhsTy] = yield* this.lower(left, scope, depth)
      const [rhsId, rhsTy] = yield* this.lower(right, scope, depth)
      if (op === "+") {
        const textBytes = (ty: CoreType): readonly [number, boolean] | undefined => {
          if (ty.kind === "text") return [ty.maxBytes, false]
          if (ty.kind === "option" && ty.inner.kind === "text") return [ty.inner.maxBytes, true]
          return undefined
        }
        const lt = textBytes(lhsTy)
        const rt = textBytes(rhsTy)
        if (lt && rt) {
          const aId = lt[1] ? this.bind({ kind: "text", maxBytes: lt[0] }, { kind: "unwrap", value: lhsId })[0] : lhsId
          const bId = rt[1] ? this.bind({ kind: "text", maxBytes: rt[0] }, { kind: "unwrap", value: rhsId })[0] : rhsId
          return this.bind({ kind: "text", maxBytes: lt[0] + rt[0] }, { kind: "bin", fun: "add", lhs: aId, rhs: bId })
        }
      }
      if (this.scaled && !(lhsTy.kind === "int" && rhsTy.kind === "int") && isNumericCoreTy(lhsTy) && isNumericCoreTy(rhsTy)) {
        const scaledFun: CoreWireScaledOp = op === "+" ? "add" : op === "-" ? "subtract" : "multiply"
        return this.bind({ kind: "decimal", ...widestDecimal(this.scaled.scale) }, {
          kind: "scaled-binary",
          fun: scaledFun,
          lhs: lhsId,
          rhs: rhsId,
          scale: this.scaled.scale,
          rounding: this.scaled.rounding,
        })
      }
      const fun: CoreWireBinOp = op === "+" ? "add" : op === "-" ? "sub" : "mul"
      const ty: CoreType = lhsTy.kind === "int" && rhsTy.kind === "int" ? { kind: "int", lo: I64_MIN_TEXT, hi: I64_MAX_TEXT } : lhsTy
      return this.bind(ty, { kind: "bin", fun, lhs: lhsId, rhs: rhsId })
    })
  }

  private lowerClosure(expr: Extract<Expr, { _tag: "Closure" }>, scope: Scope, depth: number): Effect.Effect<Lowered, ExprError> {
    return Effect.gen({ self: this }, function* () {
      if (expr.fn !== "all" && expr.fn !== "some") {
        return yield* exprFail("NORN-FLOW-EXPRESSION", `unfused ${expr.fn} closure has no direct CoreProgram list builder`)
      }
      const [listId, listTy] = yield* this.lower(expr.list, scope, depth)
      if (listTy.kind !== "list") return yield* exprFail("NORN-FLOW-TYPE", "closure requires a bounded list")
      const isAll = expr.fn === "all"
      const [init] = this.bind({ kind: "bool" }, { kind: "const", value: { kind: "bool", value: isAll } })
      const acc = this.fresh()
      const elemId = this.fresh()
      const outer = this.lets
      this.lets = []
      this.binders.push({ id: expr.binder as number, valId: elemId, ty: listTy.elem })
      const step = yield* this.foldStep(expr.body, scope, depth, acc, isAll).pipe(Effect.ensuring(Effect.sync(() => { this.binders.pop(); this.lets = outer })))
      return this.bind({ kind: "bool" }, { kind: "fold", list: listId, init, acc, elem: elemId, step })
    })
  }

  private foldStep(body: Expr, scope: Scope, depth: number, acc: number, isAll: boolean): Effect.Effect<CoreWireBlock, ExprError> {
    return Effect.gen({ self: this }, function* () {
      const [pred] = yield* this.lower(body, scope, depth)
      const [combined] = this.bind({ kind: "bool" }, { kind: "bin", fun: isAll ? "and" : "or", lhs: acc, rhs: pred })
      return { lets: this.lets, result: combined }
    })
  }

  private lowerCall(expr: Extract<Expr, { _tag: "Call" }>, scope: Scope, depth: number): Effect.Effect<Lowered, ExprError> {
    return Effect.gen({ self: this }, function* () {
      const args = expr.args
      switch (expr.fn) {
        case "trim": {
          const [arg, ty] = yield* this.lower(args[0]!, scope, depth)
          return this.bind(ty, { kind: "un", fun: "trim", arg })
        }
        case "len": {
          const [arg, ty] = yield* this.lower(args[0]!, scope, depth)
          const hi = ty.kind === "text" ? ty.maxBytes : ty.kind === "list" ? ty.maxLen : DEFAULT_LIST_MAX_LEN
          return this.bind({ kind: "int", lo: 0, hi }, { kind: "un", fun: "len", arg })
        }
        case "startsWith": {
          const [text] = yield* this.lower(args[0]!, scope, depth)
          const [prefix] = yield* this.lower(args[1]!, scope, depth)
          return this.bind({ kind: "bool" }, { kind: "starts-with", text, prefix })
        }
        case "take": {
          const [text, ty] = yield* this.lower(args[0]!, scope, depth)
          const count = args[1]?._tag === "Literal" && typeof args[1].value === "number" ? args[1].value : 0
          const maxBytes = ty.kind === "text" ? Math.min(ty.maxBytes, count * 4) : count * 4
          return this.bind({ kind: "text", maxBytes }, { kind: "take", text, count })
        }
        case "days_between": {
          const [from] = yield* this.lower(args[0]!, scope, depth)
          const [to] = yield* this.lower(args[1]!, scope, depth)
          return this.bind({ kind: "int", lo: DAYS_BETWEEN_MIN, hi: DAYS_BETWEEN_MAX }, { kind: "days-between", from, to })
        }
        case "seconds_between": {
          const [from, fromTy] = yield* this.lower(args[0]!, scope, depth)
          const [to, toTy] = yield* this.lower(args[1]!, scope, depth)
          if (fromTy.kind !== "instant" || toTy.kind !== "instant") {
            return yield* exprFail("NORN-FLOW-TYPE", `seconds_between requires two instant operands, not ${fromTy.kind} and ${toTy.kind}`)
          }
          return this.bind({ kind: "decimal", ...widestDecimal(SECONDS_BETWEEN_SCALE) }, { kind: "seconds-between", from, to })
        }
        case "add_days": {
          const [date] = yield* this.lower(args[0]!, scope, depth)
          const [days] = yield* this.lower(args[1]!, scope, depth)
          return this.bind({ kind: "date" }, { kind: "add-days", date, days })
        }
        case "add_seconds": {
          const [instant, instantTy] = yield* this.lower(args[0]!, scope, depth)
          if (instantTy.kind !== "instant") {
            return yield* exprFail("NORN-FLOW-TYPE", `add_seconds requires an instant operand, not ${instantTy.kind}`)
          }
          const [seconds] = yield* this.lower(args[1]!, scope, depth)
          return this.bind({ kind: "instant" }, { kind: "add-seconds", instant, seconds })
        }
        case "intervals_overlap": {
          const [aStart] = yield* this.lower(args[0]!, scope, depth)
          const [aEnd] = yield* this.lower(args[1]!, scope, depth)
          const [bStart] = yield* this.lower(args[2]!, scope, depth)
          const [bEnd] = yield* this.lower(args[3]!, scope, depth)
          return this.bind({ kind: "bool" }, { kind: "intervals-overlap", aStart, aEnd, bStart, bEnd })
        }
        case "resolve_local_timestamp": {
          const [local] = yield* this.lower(args[0]!, scope, depth)
          const [zone] = yield* this.lower(args[1]!, scope, depth)
          const policyArg = args[2]!
          const validDst = (v: string): boolean => v === "reject" || v === "earlier" || v === "later"
          let policy: number
          if (policyArg._tag === "Literal" && typeof policyArg.value === "string") {
            if (!validDst(policyArg.value)) {
              return yield* exprFail("NORN-FLOW-LITERAL", `resolveLocalTimestamp DST policy must be "reject", "earlier", or "later", not ${JSON.stringify(policyArg.value)}`)
            }
            ;[policy] = yield* this.lower(policyArg, scope, depth)
          } else {
            const [policyId, policyTy] = yield* this.lower(policyArg, scope, depth)
            if (policyTy.kind !== "enum" || policyTy.values.length === 0 || !policyTy.values.every(validDst)) {
              return yield* exprFail("NORN-FLOW-TYPE", "resolveLocalTimestamp DST policy must be a core.time.dst_policy enum or valid string literal (\"reject\", \"earlier\", or \"later\")")
            }
            policy = policyId
          }
          return this.bind({ kind: "instant" }, { kind: "resolve-local-timestamp", local, zone, policy })
        }
        case "date": {
          if (args[0]?._tag === "Literal" && typeof args[0].value === "string") {
            return this.bind({ kind: "date" }, { kind: "const", value: { kind: "date", value: args[0].value } })
          }
          return yield* this.lower(args[0]!, scope, depth)
        }
        case "timestamp": return yield* this.lower(args[0]!, scope, depth)
        case "dateBefore":
        case "timestampBefore": return yield* this.lowerCompare("<", args[0]!, args[1]!, scope, depth)
        case "timestampAtOrBefore": return yield* this.lowerCompare("<=", args[0]!, args[1]!, scope, depth)
        case "concat": {
          const [lhsId, lhsTy] = yield* this.lower(args[0]!, scope, depth)
          const [rhsId, rhsTy] = yield* this.lower(args[1]!, scope, depth)
          if (lhsTy.kind !== "list" || rhsTy.kind !== "list") {
            return yield* exprFail("NORN-FLOW-TYPE", "concat requires two list operands")
          }
          const elem = lhsTy.elem.kind === "json-ext" && lhsTy.maxLen === 0
            ? rhsTy.elem
            : rhsTy.elem.kind === "json-ext" && rhsTy.maxLen === 0
              ? lhsTy.elem
              : (joinCoreTypes(lhsTy.elem, rhsTy.elem) ?? { kind: "json-ext" })
          const maxLen = Math.min(lhsTy.maxLen + rhsTy.maxLen, 10_000)
          return this.bind({ kind: "list", elem, maxLen }, { kind: "list-concat", lhs: lhsId, rhs: rhsId })
        }
        default:
          return yield* exprFail("NORN-FLOW-EXPRESSION", `${expr.fn} has no typed CoreProgram operation yet`)
      }
    })
  }

  finish(result: number): CoreWireProgram {
    return { params: [], body: { lets: this.lets, result } }
  }
}

function isNumericCoreTy(ty: CoreType): boolean {
  return ty.kind === "int" || ty.kind === "decimal" || ty.kind === "quantity"
}

export const lowerCoreProgram = (expr: Expr, scope: Scope, scaled?: CoreWireScaledProfile): Effect.Effect<CoreWireProgram, ExprError> =>
  Effect.suspend(() => {
    const lowerer = new CoreLowerer(scaled)
    return Effect.map(lowerer.lower(expr, scope, 0), ([result]) => lowerer.finish(result))
  })
export function lowerCore(expr: Expr, scope: Scope, scaled?: CoreWireScaledProfile): CoreWireProgram {
  return Effect.runSync(lowerCoreProgram(expr, scope, scaled))
}

export { coreEmptyList }
