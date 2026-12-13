/**
 * Typed `CoreProgram` lowering for TypeScript builder `Expr` ASTs.
 *
 * Mirrors `crates/norn-authoring/src/compiler/expr_render.rs` and
 * `zen_parser.rs` so TS builder lowering produces byte-identical
 * `CoreProgram` wire IR with zero ZEN text rendering.
 */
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
import { type Expr, ExprError, type Scope, resolveBinding } from "./expr.ts"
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

function parseDecimalLiteral(text: string): readonly [number, string] {
  const trimmed = text.trim()
  if (!trimmed || /e/i.test(trimmed)) throw new ExprError("NORN-FLOW-EXPRESSION", `numeric literal ${JSON.stringify(text)} is not a canonical exact decimal`)
  const unsigned = trimmed.startsWith("-") ? trimmed.slice(1) : trimmed
  const parts = unsigned.split(".")
  if (parts.length === 1 && /^\d+$/.test(parts[0]!)) return [0, trimmed]
  if (parts.length === 2 && /^\d+$/.test(parts[0]!) && /^\d+$/.test(parts[1]!)) {
    if (parts[1]!.length > MAX_DECIMAL_SCALE) throw new ExprError("NORN-FLOW-TYPE", "decimal literal exceeds scale 28")
    return [parts[1]!.length, trimmed]
  }
  throw new ExprError("NORN-FLOW-EXPRESSION", `numeric literal ${JSON.stringify(text)} is not a canonical exact decimal`)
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

  private lowerBlock(expr: Expr, scope: Scope, depth: number): readonly [CoreWireBlock, CoreType] {
    const outer = this.lets
    this.lets = []
    try {
      const [result, ty] = this.lower(expr, scope, depth)
      const inner = this.lets
      this.lets = outer
      return [{ lets: inner, result }, ty]
    } catch (err) {
      this.lets = outer
      throw err
    }
  }

  private constBoolBlock(value: boolean): CoreWireBlock {
    const result = this.fresh()
    return { lets: [{ id: result, ty: { kind: "bool" }, op: { kind: "const", value: { kind: "bool", value } } }], result }
  }

  lower(expr: Expr, scope: Scope, depth = 0): Lowered {
    if (depth > MAX_LOWER_DEPTH) throw new ExprError("NORN-FLOW-UNBOUNDED", "expression nests deeper than the compiler bound")
    const next = depth + 1
    switch (expr._tag) {
      case "Literal": return this.lowerLiteral(expr.value)
      case "Input": return this.lowerInput(expr.name, expr.path, scope, next)
      case "Bound": return this.lowerBound(expr.binder as number, expr.path)
      case "Not": {
        const [arg] = this.lower(expr.operand, scope, next)
        return this.bind({ kind: "bool" }, { kind: "un", fun: "not", arg })
      }
      case "Logical": {
        const [lhs] = this.lower(expr.left, scope, next)
        if (expr.op === "and") {
          const [rhs] = this.lowerBlock(expr.right, scope, next)
          return this.bind({ kind: "bool" }, { kind: "if", cond: lhs, then: rhs, otherwise: this.constBoolBlock(false) })
        }
        const [rhs] = this.lowerBlock(expr.right, scope, next)
        return this.bind({ kind: "bool" }, { kind: "if", cond: lhs, then: this.constBoolBlock(true), otherwise: rhs })
      }
      case "Compare": return this.lowerCompare(expr.op, expr.left, expr.right, scope, next)
      case "Binary": return this.lowerBinary(expr.op, expr.left, expr.right, scope, next)
      case "Conditional": {
        const [cond] = this.lower(expr.condition, scope, next)
        const [thenBlock, yesTy] = this.lowerBlock(expr.yes, scope, next)
        const [elseBlock, noTy] = this.lowerBlock(expr.no, scope, next)
        const ty = joinCoreTypes(yesTy, noTy) ?? yesTy
        return this.bind(ty, { kind: "if", cond, then: thenBlock, otherwise: elseBlock })
      }
      case "Coalesce": {
        const [valId, valTy] = this.lower(expr.value, scope, next)
        if (valTy.kind !== "option") return [valId, valTy]
        const [isSome] = this.bind({ kind: "bool" }, { kind: "un", fun: "is-some", arg: valId })
        const outer = this.lets
        this.lets = []
        const [unwrapId, unwrapTy] = this.bind(valTy.inner, { kind: "unwrap", value: valId })
        const thenBlock: CoreWireBlock = { lets: this.lets, result: unwrapId }
        this.lets = outer
        const [elseBlock, fbTy] = this.lowerBlock(expr.fallback, scope, next)
        const ty = joinCoreTypes(unwrapTy, fbTy) ?? unwrapTy
        return this.bind(ty, { kind: "if", cond: isSome, then: thenBlock, otherwise: elseBlock })
      }
      case "Record": {
        const fields: Record<string, number> = {}
        const members: Record<string, CoreType> = {}
        for (const [key, val] of expr.fields) {
          const [id, ty] = this.lower(val, scope, next)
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
          const [id, ty] = this.lower(item, scope, next)
          elemTy = elemTy ? (joinCoreTypes(elemTy, ty) ?? { kind: "json-ext" }) : ty
          ids.push(id)
        }
        return this.bind({ kind: "list", elem: elemTy!, maxLen: ids.length }, { kind: "list", items: ids })
      }
      case "Closure": return this.lowerClosure(expr, scope, next)
      case "Call": return this.lowerCall(expr, scope, next)
    }
  }

  private lowerLiteral(val: string | number | boolean | null): Lowered {
    if (val === null) return this.bind(untypedNone(), { kind: "const", value: { kind: "none" } })
    if (typeof val === "boolean") return this.bind({ kind: "bool" }, { kind: "const", value: { kind: "bool", value: val } })
    if (typeof val === "string") return this.bind({ kind: "text", maxBytes: utf8Bytes(val) }, { kind: "const", value: { kind: "text", value: val } })
    if (Number.isInteger(val) && Number.isSafeInteger(val)) {
      return this.bind({ kind: "int", lo: val, hi: val }, { kind: "const", value: { kind: "int", value: val } })
    }
    const [scale, dec] = parseDecimalLiteral(String(val))
    return this.bind({ kind: "decimal", scale, lo: dec, hi: dec }, { kind: "const", value: { kind: "decimal", value: dec } })
  }

  private lowerInput(name: string, path: ReadonlyArray<string>, scope: Scope, depth: number): Lowered {
    const resolved = resolveBinding(scope.get(name), name, path)
    if (resolved.kind === "inline") return this.lower(resolved.expr, resolved.scope, depth)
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
    throw new ExprError("NORN-FLOW-EXPRESSION", "empty read path")
  }

  private lowerBound(binder: number, path: ReadonlyArray<string>): Lowered {
    const entry = [...this.binders].reverse().find((b) => b.id === binder)
    if (!entry) throw new ExprError("NORN-FLOW-EXPRESSION", "unbound closure variable")
    let id = entry.valId
    let ty = entry.ty
    for (const seg of path) {
      if (ty.kind !== "record" || !Object.hasOwn(ty.members, seg)) {
        throw new ExprError("NORN-FLOW-SLICE", `closure record has no field ${JSON.stringify(seg)}`)
      }
      ;[id, ty] = this.bind(ty.members[seg]!, { kind: "field", record: id, field: seg })
    }
    return [id, ty]
  }

  private lowerCompare(op: "==" | "!=" | "<" | "<=" | ">" | ">=", left: Expr, right: Expr, scope: Scope, depth: number): Lowered {
    if (op === "==" || op === "!=") {
      const target = right._tag === "Literal" && right.value === null ? left : left._tag === "Literal" && left.value === null ? right : undefined
      if (target) {
        const [valId, valTy] = this.lower(target, scope, depth)
        if (valTy.kind === "option") {
          const [isSome] = this.bind({ kind: "bool" }, { kind: "un", fun: "is-some", arg: valId })
          return op === "!=" ? [isSome, { kind: "bool" }] : this.bind({ kind: "bool" }, { kind: "un", fun: "not", arg: isSome })
        }
      }
    }
    const [lhsId, lhsTy] = this.lower(left, scope, depth)
    const [rhsId, rhsTy] = this.lower(right, scope, depth)
    const [a, b] = this.align(lhsId, lhsTy, rhsId, rhsTy)
    const map: Record<typeof op, CoreWireBinOp> = { "==": "eq", "!=": "ne", "<": "lt", "<=": "le", ">": "gt", ">=": "ge" }
    return this.bind({ kind: "bool" }, { kind: "bin", fun: map[op], lhs: a[0], rhs: b[0] })
  }

  private align(lhsId: number, lhsTy: CoreType, rhsId: number, rhsTy: CoreType): readonly [Lowered, Lowered] {
    const retype = (id: number, hint: CoreType): CoreType | undefined => {
      const idx = this.lets.findIndex((l) => l.id === id)
      if (idx < 0) return undefined
      const entry = this.lets[idx]!
      if (entry.op.kind !== "const") return undefined
      if (entry.op.value.kind === "text" && hint.kind === "enum" && hint.values.includes(entry.op.value.value)) {
        const nextTy: CoreType = { kind: "enum", values: [entry.op.value.value] }
        this.lets[idx] = { id, ty: nextTy, op: { kind: "const", value: { kind: "enum", value: entry.op.value.value } } }
        return nextTy
      }
      return undefined
    }
    const r = retype(rhsId, lhsTy)
    if (r) return [[lhsId, lhsTy], [rhsId, r]]
    const l = retype(lhsId, rhsTy)
    if (l) return [[lhsId, l], [rhsId, rhsTy]]
    return [[lhsId, lhsTy], [rhsId, rhsTy]]
  }

  private lowerBinary(op: "+" | "-" | "*" | "/" | "%" | "in", left: Expr, right: Expr, scope: Scope, depth: number): Lowered {
    if (op === "in") {
      const [needleId, needleTy] = this.lower(left, scope, depth)
      if (right._tag === "List") {
        if (right.items.length === 0) return this.bind({ kind: "bool" }, { kind: "const", value: { kind: "bool", value: false } })
        let acc: number | undefined
        for (const item of right.items) {
          const [candId, candTy] = this.lower(item, scope, depth)
          const [a, b] = this.align(needleId, needleTy, candId, candTy)
          const [eq] = this.bind({ kind: "bool" }, { kind: "bin", fun: "eq", lhs: a[0], rhs: b[0] })
          acc = acc === undefined ? eq : this.bind({ kind: "bool" }, { kind: "bin", fun: "or", lhs: acc, rhs: eq })[0]
        }
        return [acc!, { kind: "bool" }]
      }
      throw new ExprError("NORN-FLOW-TYPE", "membership requires a list")
    }
    if (op === "%") throw new ExprError("NORN-FLOW-EXPRESSION", `${op} is not supported in typed CoreProgram`)
    if (op === "/") {
      if (!this.scaled) throw new ExprError("NORN-FLOW-EXPRESSION", "/ requires explicit rounding in typed CoreProgram")
      const [lhsId, lhsTy] = this.lower(left, scope, depth)
      const [rhsId, rhsTy] = this.lower(right, scope, depth)
      if (!isNumericCoreTy(lhsTy) || !isNumericCoreTy(rhsTy)) {
        throw new ExprError("NORN-FLOW-TYPE", "scaled division requires numeric operands")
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
    const [lhsId, lhsTy] = this.lower(left, scope, depth)
    const [rhsId, rhsTy] = this.lower(right, scope, depth)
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
  }

  private lowerClosure(expr: Extract<Expr, { _tag: "Closure" }>, scope: Scope, depth: number): Lowered {
    if (expr.fn !== "all" && expr.fn !== "some") {
      throw new ExprError("NORN-FLOW-EXPRESSION", `unfused ${expr.fn} closure has no direct CoreProgram list builder`)
    }
    const [listId, listTy] = this.lower(expr.list, scope, depth)
    if (listTy.kind !== "list") throw new ExprError("NORN-FLOW-TYPE", "closure requires a bounded list")
    const isAll = expr.fn === "all"
    const [init] = this.bind({ kind: "bool" }, { kind: "const", value: { kind: "bool", value: isAll } })
    const acc = this.fresh()
    const elemId = this.fresh()
    const outer = this.lets
    this.lets = []
    this.binders.push({ id: expr.binder as number, valId: elemId, ty: listTy.elem })
    try {
      const [pred] = this.lower(expr.body, scope, depth)
      const [combined] = this.bind({ kind: "bool" }, { kind: "bin", fun: isAll ? "and" : "or", lhs: acc, rhs: pred })
      const step: CoreWireBlock = { lets: this.lets, result: combined }
      this.lets = outer
      return this.bind({ kind: "bool" }, { kind: "fold", list: listId, init, acc, elem: elemId, step })
    } finally {
      this.binders.pop()
      this.lets = outer
    }
  }

  private lowerCall(expr: Extract<Expr, { _tag: "Call" }>, scope: Scope, depth: number): Lowered {
    const args = expr.args
    switch (expr.fn) {
      case "trim": {
        const [arg, ty] = this.lower(args[0]!, scope, depth)
        return this.bind(ty, { kind: "un", fun: "trim", arg })
      }
      case "len": {
        const [arg, ty] = this.lower(args[0]!, scope, depth)
        const hi = ty.kind === "text" ? ty.maxBytes : ty.kind === "list" ? ty.maxLen : DEFAULT_LIST_MAX_LEN
        return this.bind({ kind: "int", lo: 0, hi }, { kind: "un", fun: "len", arg })
      }
      case "startsWith": {
        const [text] = this.lower(args[0]!, scope, depth)
        const [prefix] = this.lower(args[1]!, scope, depth)
        return this.bind({ kind: "bool" }, { kind: "starts-with", text, prefix })
      }
      case "take": {
        const [text, ty] = this.lower(args[0]!, scope, depth)
        const count = args[1]?._tag === "Literal" && typeof args[1].value === "number" ? args[1].value : 0
        const maxBytes = ty.kind === "text" ? Math.min(ty.maxBytes, count * 4) : count * 4
        return this.bind({ kind: "text", maxBytes }, { kind: "take", text, count })
      }
      case "days_between": {
        const [from] = this.lower(args[0]!, scope, depth)
        const [to] = this.lower(args[1]!, scope, depth)
        return this.bind({ kind: "int", lo: DAYS_BETWEEN_MIN, hi: DAYS_BETWEEN_MAX }, { kind: "days-between", from, to })
      }
      case "seconds_between": {
        const [from, fromTy] = this.lower(args[0]!, scope, depth)
        const [to, toTy] = this.lower(args[1]!, scope, depth)
        if (fromTy.kind !== "instant" || toTy.kind !== "instant") {
          throw new ExprError("NORN-FLOW-TYPE", `seconds_between requires two instant operands, not ${fromTy.kind} and ${toTy.kind}`)
        }
        return this.bind({ kind: "decimal", ...widestDecimal(SECONDS_BETWEEN_SCALE) }, { kind: "seconds-between", from, to })
      }
      case "add_days": {
        const [date] = this.lower(args[0]!, scope, depth)
        const [days] = this.lower(args[1]!, scope, depth)
        return this.bind({ kind: "date" }, { kind: "add-days", date, days })
      }
      case "add_seconds": {
        const [instant, instantTy] = this.lower(args[0]!, scope, depth)
        if (instantTy.kind !== "instant") {
          throw new ExprError("NORN-FLOW-TYPE", `add_seconds requires an instant operand, not ${instantTy.kind}`)
        }
        const [seconds] = this.lower(args[1]!, scope, depth)
        return this.bind({ kind: "instant" }, { kind: "add-seconds", instant, seconds })
      }
      case "intervals_overlap": {
        const [aStart] = this.lower(args[0]!, scope, depth)
        const [aEnd] = this.lower(args[1]!, scope, depth)
        const [bStart] = this.lower(args[2]!, scope, depth)
        const [bEnd] = this.lower(args[3]!, scope, depth)
        return this.bind({ kind: "bool" }, { kind: "intervals-overlap", aStart, aEnd, bStart, bEnd })
      }
      case "resolve_local_timestamp": {
        const [local] = this.lower(args[0]!, scope, depth)
        const [zone] = this.lower(args[1]!, scope, depth)
        const policyArg = args[2]!
        const validDst = (v: string): boolean => v === "reject" || v === "earlier" || v === "later"
        let policy: number
        if (policyArg._tag === "Literal" && typeof policyArg.value === "string") {
          if (!validDst(policyArg.value)) {
            throw new ExprError("NORN-FLOW-LITERAL", `resolveLocalTimestamp DST policy must be "reject", "earlier", or "later", not ${JSON.stringify(policyArg.value)}`)
          }
          ;[policy] = this.lower(policyArg, scope, depth)
        } else {
          const [policyId, policyTy] = this.lower(policyArg, scope, depth)
          if (policyTy.kind !== "enum" || policyTy.values.length === 0 || !policyTy.values.every(validDst)) {
            throw new ExprError("NORN-FLOW-TYPE", "resolveLocalTimestamp DST policy must be a core.time.dst_policy enum or valid string literal (\"reject\", \"earlier\", or \"later\")")
          }
          policy = policyId
        }
        return this.bind({ kind: "instant" }, { kind: "resolve-local-timestamp", local, zone, policy })
      }
      case "date": {
        if (args[0]?._tag === "Literal" && typeof args[0].value === "string") {
          return this.bind({ kind: "date" }, { kind: "const", value: { kind: "date", value: args[0].value } })
        }
        return this.lower(args[0]!, scope, depth)
      }
      case "timestamp": return this.lower(args[0]!, scope, depth)
      case "dateBefore":
      case "timestampBefore": return this.lowerCompare("<", args[0]!, args[1]!, scope, depth)
      case "timestampAtOrBefore": return this.lowerCompare("<=", args[0]!, args[1]!, scope, depth)
      case "concat": {
        const [lhsId, lhsTy] = this.lower(args[0]!, scope, depth)
        const [rhsId, rhsTy] = this.lower(args[1]!, scope, depth)
        if (lhsTy.kind !== "list" || rhsTy.kind !== "list") {
          throw new ExprError("NORN-FLOW-TYPE", "concat requires two list operands")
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
        throw new ExprError("NORN-FLOW-EXPRESSION", `${expr.fn} has no typed CoreProgram operation yet`)
    }
  }

  finish(result: number): CoreWireProgram {
    return { params: [], body: { lets: this.lets, result } }
  }
}

function isNumericCoreTy(ty: CoreType): boolean {
  return ty.kind === "int" || ty.kind === "decimal" || ty.kind === "quantity"
}

/** Lower a type-checked `Expr` in `scope` directly to a parameter-free `CoreProgram`. */
export function lowerCore(expr: Expr, scope: Scope, scaled?: CoreWireScaledProfile): CoreWireProgram {
  const lowerer = new CoreLowerer(scaled)
  const [result] = lowerer.lower(expr, scope, 0)
  return lowerer.finish(result)
}

export { coreEmptyList }
