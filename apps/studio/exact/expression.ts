import type { DraftType } from "./studio-schema.ts"
import type { RuleName } from "./rule-sentence.ts"

export type Expression = { op: string; args: ExpressionArg[]; type?: DraftType["kind"] }
export type ExpressionArg = Expression | string | number | boolean | null | ExpressionArg[]
export type ExpressionScope = Record<string, { type: DraftType; source: string; name?: RuleName }>
export class ExpressionError extends Error {
  constructor(
    message: string,
    readonly start: number,
    readonly end: number,
  ) {
    super(message)
  }
}
type Token = { text: string; start: number; end: number; kind: "name" | "number" | "string" | "op" | "eof" }
function quotedValue({ text, start, end }: Token): string {
  const value =
    text[0] === "'"
      ? '"' +
        text.slice(1, -1).replace(/\\.|"/g, (token) => (token === "\\'" ? "'" : token === '"' ? '\\"' : token)) +
        '"'
      : text
  try {
    return JSON.parse(value)
  } catch {
    throw new ExpressionError("Check the escape sequence in this string", start, end)
  }
}
const tokenize = (s: string): Token[] => {
  const out: Token[] = []
  const re =
    /\s+|(?:[A-Za-z_][\w]*(?:\.[A-Za-z_][\w]*)*)|(?:\d+(?:\.\d+)?)|(?:"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*')|(?:&&|\|\||==|!=|<=|>=|=>|[(),+*/!<>-])/gy
  let at = 0
  while (at < s.length) {
    re.lastIndex = at
    const m = re.exec(s)
    if (!m) throw new ExpressionError("Unexpected character", at, at + 1)
    at = re.lastIndex
    if (/^\s+$/.test(m[0])) continue
    const text = m[0],
      kind = /^['"]/.test(text) ? "string" : /^\d/.test(text) ? "number" : /^[A-Za-z_]/.test(text) ? "name" : "op"
    if (out.length >= 1023) throw new ExpressionError("Split this expression into smaller parts", m.index, at)
    out.push({ text, start: m.index, end: at, kind })
  }
  out.push({ text: "", start: s.length, end: s.length, kind: "eof" })
  return out
}
const bp: Record<string, number> = {
  "||": 1,
  "&&": 2,
  "==": 3,
  "!=": 3,
  "<": 3,
  "<=": 3,
  ">": 3,
  ">=": 3,
  "+": 4,
  "-": 4,
  "*": 5,
  "/": 5,
}
const modes = ["refuse", "half_even", "half_away_from_zero", "floor", "toward_zero"]
const spans = new WeakMap<Expression, Token>()
const sources = new WeakMap<Expression, string>()
export function expressionRange(tree: Expression, construct: string): [number, number] | undefined {
  const token = spans.get(tree)
  if (token && sources.get(tree) === construct) return [token.start, token.end]
  for (const arg of tree.args)
    if (arg && typeof arg === "object" && !Array.isArray(arg)) {
      const span = expressionRange(arg, construct)
      if (span) return span
    }
}
const primitive = (t: DraftType): DraftType => (t.kind === "named" ? primitive(t.inner) : t)
const q = JSON.stringify
export function parseExpression(text: string, scope: ExpressionScope, expected?: DraftType): Expression {
  const tokens = tokenize(text)
  let i = 0
  const peek = () => tokens[i] ?? tokens[tokens.length - 1]!,
    take = () => tokens[i++]!
  const fail = (message: string, token = peek()): never => {
    throw new ExpressionError(message, token.start, token.end)
  }
  const parse = (min = 0): Expression => {
    const t = take()
    let left!: Expression
    if (t.text === "(") {
      left = parse()
      if (take().text !== ")") fail("Expected )", tokens[i - 1]!)
    } else if (t.text === "!" || t.text === "-") left = { op: t.text === "!" ? "not" : "neg", args: [parse(6)] }
    else if (t.kind === "number")
      left = t.text.includes(".") ? { op: "dec", args: [t.text] } : { op: "int", args: [Number(t.text)] }
    else if (t.kind === "string")
      left = {
        op: "text",
        args: [quotedValue(t)],
      }
    else if (t.kind === "name" && t.text === "null") left = { op: "null", args: [] }
    else if (t.kind === "name" && (t.text === "true" || t.text === "false"))
      left = { op: "bool", args: [t.text === "true"] }
    else if (t.kind === "name" && peek().text === "(") {
      take()
      const args: ExpressionArg[] = []
      if (peek().text !== ")") {
        if (t.text === "fold") {
          args.push(parse())
          if (take().text !== ",") fail("Expected initial value")
          args.push(parse())
          if (take().text !== ",") fail("Expected fold step")
          for (const part of ["(", "acc", ",", "item", ")", "=>"])
            if (take().text !== part) fail("Use (acc, item) => expression", tokens[i - 1]!)
          args.push(parse())
        } else if (t.text === "match") {
          args.push(parse())
          while (peek().text === ",") {
            take()
            const p = take()
            const pattern: Expression =
              p.text === "any"
                ? { op: "pattern:any", args: [] }
                : p.text === "none"
                  ? { op: "pattern:none", args: [] }
                  : p.text === "some"
                    ? { op: "pattern:some", args: [] }
                    : p.kind === "string"
                      ? { op: "pattern:is", args: [quotedValue(p)] }
                      : p.kind === "number"
                        ? { op: "pattern:is", args: [Number(p.text)] }
                        : p.text === "true" || p.text === "false"
                          ? { op: "pattern:is", args: [p.text === "true"] }
                          : fail("Expected a match pattern", p)
            if (take().text !== "=>") fail("Expected => after pattern")
            const value = parse()
            args.push({ op: "arm", args: [pattern, value] })
          }
        } else {
          do {
            args.push(parse())
          } while (peek().text === "," && (take(), true))
        }
      }
      if (take().text !== ")") fail("Expected )", tokens[i - 1]!)
      left = { op: t.text, args }
    } else if (t.kind === "name" && modes.includes(t.text)) left = { op: "text", args: [t.text] }
    else if (t.kind === "name") {
      left = { op: "ref", args: [t.text] }
    } else fail("Expected an expression", t)
    if (!spans.has(left)) spans.set(left, { ...t, end: tokens[i - 1]!.end })
    while (Object.hasOwn(bp, peek().text) && bp[peek().text]! > min) {
      const token = take(),
        op = token.text,
        right = parse(bp[op]!)
      left = {
        op: (
          {
            "||": "or",
            "&&": "and",
            "==": "eq",
            "!=": "ne",
            "<": "lt",
            "<=": "le",
            ">": "gt",
            ">=": "ge",
            "+": "add",
            "-": "sub",
            "*": "mul",
            "/": "div",
          } as Record<string, string>
        )[op]!,
        args: [left, right],
      }
      spans.set(left, token)
    }
    return left
  }
  const tree = parse()
  if (peek().kind !== "eof") fail("Unexpected token")
  const result = check(tree, scope)
  if (expected && !compatible(primitive(expected), result.type))
    invalid(tree, "Expected " + expected.kind + ", received " + result.type.kind)
  return tree
}
function invalid(e: Expression, message: string): never {
  const token = spans.get(e)
  throw new ExpressionError(message, token?.start ?? 0, token?.end ?? 0)
}
const numeric = (type: DraftType) => type.kind === "decimal" || type.kind === "int"
function compatible(a: DraftType, b: DraftType): boolean {
  if (a.kind === "option")
    return b === none || compatible(primitive(a.inner), b.kind === "option" ? primitive(b.inner) : b)
  return a.kind === b.kind || (a.kind === "decimal" && b.kind === "int") || (a.kind === "enum" && b.kind === "text")
}
const bool: DraftType = { kind: "bool" }
const int: DraftType = { kind: "int", lo: Number.MIN_SAFE_INTEGER, hi: Number.MAX_SAFE_INTEGER }
const string: DraftType = { kind: "text", maxBytes: 65535 }
const none: DraftType = { kind: "option", inner: string }
const decimal = (scale: number): DraftType => ({ kind: "decimal", lo: "-1e38", hi: "1e38", scale })
const infix: Record<string, string> = {
  or: "||",
  and: "&&",
  eq: "==",
  ne: "!=",
  lt: "<",
  le: "<=",
  gt: ">",
  ge: ">=",
  add: "+",
  sub: "-",
  mul: "*",
  div: "/",
}
type Checked = { type: DraftType; source: string }
function check(e: Expression, scope: ExpressionScope, depth = 0): Checked {
  const result = lower(e, scope, depth)
  if (e.type !== undefined && e.type !== result.type.kind) invalid(e, "The model type changed. Review this expression.")
  if (spans.has(e)) e.type = result.type.kind
  sources.set(e, result.source)
  return result
}
function lower(e: Expression, scope: ExpressionScope, depth: number): Checked {
  if (!e || typeof e !== "object" || typeof e.op !== "string" || !Array.isArray(e.args) || depth > 128)
    throw Error("Invalid expression tree")
  const { op, args } = e
  const fail = (message: string): never => invalid(e, message)
  const count = (n: number) => {
    if (args.length !== n) fail(op + " needs " + n + " arguments")
  }
  const first = args[0]
  if (op === "null") {
    count(0)
    return { type: none, source: "null" }
  }
  if (op === "ref") {
    count(1)
    if (typeof first !== "string" || !Object.hasOwn(scope, first)) return fail("Unknown name " + String(first))
    const ref = scope[first]!
    return { type: primitive(ref.type), source: ref.source }
  }
  if (["int", "dec", "text", "bool"].includes(op)) {
    count(1)
    const type =
      op === "bool" && typeof first === "boolean"
        ? bool
        : op === "text" && typeof first === "string"
          ? string
          : op === "int" && Number.isSafeInteger(first)
            ? int
            : op === "dec" && typeof first === "string" && /^\d+\.\d+$/.test(first)
              ? decimal(first.split(".")[1]!.length)
              : fail("Invalid " + op + " literal")
    return { type, source: op === "text" ? q(first) : "E." + op + "(" + q(first) + ")" }
  }
  const read = (index: number, local = scope) => check(args[index] as Expression, local, depth + 1)
  if (op === "fold") {
    count(3)
    const list = read(0),
      start = read(1)
    if (list.type.kind !== "list") return fail("Fold requires a list")
    const row = primitive(list.type.inner)
    const inner: ExpressionScope = Object.fromEntries(Object.entries(scope).filter(([k]) => !k.startsWith("item.")))
    inner.acc = { type: start.type, source: "acc" }
    inner.item = { type: row, source: "item" }
    if (row.kind === "record")
      for (const m of row.members) {
        if (!/^[a-zA-Z_]\w*$/.test(m.name)) fail("Invalid record member")
        inner["item." + m.name] = { type: m.type, source: "item." + m.name }
      }
    const body = read(2, inner)
    if (!compatible(start.type, body.type)) fail("Fold step must return " + start.type.kind)
    return {
      type: start.type,
      source: "E.fold(" + list.source + "," + start.source + ",(acc,item)=>" + body.source + ")",
    }
  }
  if (op === "match") {
    const subject = read(0)
    let type: DraftType | undefined
    const arms = args.slice(1).map((a) => {
      const arm = a as Expression
      if (arm?.op !== "arm" || arm.args.length !== 2) fail("Expected a match arm")
      const pattern = arm.args[0] as Expression
      const value = check(arm.args[1] as Expression, scope, depth + 1)
      if (type && !compatible(type, value.type)) fail("Match arms must return the same type")
      type = value.type
      const literal = pattern.args[0]
      const pat =
        pattern.op === "pattern:any"
          ? "P.any()"
          : pattern.op === "pattern:none" && subject.type.kind === "option"
            ? "P.none()"
            : pattern.op === "pattern:some" && subject.type.kind === "option"
              ? "P.some(P.any())"
              : pattern.op === "pattern:is" && ["string", "number", "boolean"].includes(typeof literal)
                ? "P.is(" + q(literal) + ")"
                : fail("Invalid match pattern")
      return "{when:[" + pat + "],value:" + value.source + "}"
    })
    if (!type) return fail("Add a match arm")
    return { type, source: "Norn.match([" + subject.source + "],[" + arms.join(",") + "])" }
  }
  const arity =
    op === "round" || op === "if"
      ? 3
      : op === "div" && args.length === 4
        ? 4
        : ["abs", "neg", "not", "len", "trim", "isSome"].includes(op)
          ? 1
          : 2
  count(arity)
  const values = args.map((_, i) => read(i))
  const a = values[0]!.type,
    b = values[1]?.type
  const emit = (type: DraftType) => ({ type, source: "E." + op + "(" + values.map((v) => v.source).join(",") + ")" })
  if (["and", "or", "not"].includes(op)) {
    if (values.some((v) => v.type.kind !== "bool")) fail("Boolean operands required")
    return emit(bool)
  }
  if (op === "if") {
    if (a.kind !== "bool" || !compatible(b!, values[2]!.type)) fail("Use a condition and two matching values")
    return emit(b!)
  }
  if (["eq", "ne", "lt", "le", "gt", "ge"].includes(op)) {
    if (!compatible(a, b!) && !compatible(b!, a)) fail("Cannot compare " + a.kind + " and " + b!.kind)
    if (!["eq", "ne"].includes(op) && !numeric(a) && !["date", "instant", "duration"].includes(a.kind))
      fail("Choose ordered values")
    return emit(bool)
  }
  if (op === "isSome" || op === "orElse") {
    if (a.kind !== "option") return fail("Choose an optional value")
    if (b && !compatible(primitive(a.inner), b)) fail("Fallback must match " + a.inner.kind)
    return emit(b ? primitive(a.inner) : bool)
  }
  if (op === "len" && ["text", "list"].includes(a.kind)) return emit(int)
  if (op === "trim" && a.kind === "text") return emit(string)
  if (op === "at" && a.kind === "list" && b?.kind === "int") return emit({ kind: "option", inner: a.inner })
  if (!["add", "sub", "mul", "div", "round", "neg", "abs", "min", "max"].includes(op))
    return fail("Unsupported operation " + op)
  if (!numeric(a) || (b && !numeric(b))) fail("Arithmetic requires numbers")
  if (op === "round" || op === "div") {
    const scale = args.length === 2 ? (a.kind === "decimal" ? a.scale : 2) : (args.at(-2) as Expression).args[0]
    const mode = args.length === 2 ? "half_even" : (args.at(-1) as Expression).args[0]
    if (
      typeof scale !== "number" ||
      !Number.isInteger(scale) ||
      scale < 0 ||
      typeof mode !== "string" ||
      !modes.includes(mode)
    )
      return fail("Choose an integer scale and rounding mode")
    return {
      type: decimal(scale),
      source:
        op === "round"
          ? "E.round(" + values[0]!.source + "," + scale + "," + q(mode) + ")"
          : "E.div(" + values[0]!.source + "," + values[1]!.source + ",{scale:" + scale + ",rounding:" + q(mode) + "})",
    }
  }
  return emit(a.kind === "int" && b?.kind === "decimal" ? b : a)
}
export function formatExpression(e: Expression): string {
  const { op, args } = e
  const show = (i: number) => formatExpression(args[i] as Expression)
  if (["ref", "int", "dec", "bool"].includes(op)) return String(args[0])
  if (op === "null") return "null"
  if (op === "text" || op === "pattern:is") return q(args[0])
  if (op.startsWith("pattern:")) return op.slice(8)
  if (op === "arm") return show(0) + " => " + show(1)
  if (op === "fold") return "fold(" + show(0) + ", " + show(1) + ", (acc,item) => " + show(2) + ")"
  if (Object.hasOwn(infix, op) && args.length === 2) return "(" + show(0) + " " + infix[op] + " " + show(1) + ")"
  return op + "(" + args.map((_, i) => show(i)).join(", ") + ")"
}
export function expressionOptions(scope: ExpressionScope) {
  return [
    ...Object.keys(scope)
      .sort()
      .map((id) => ({ id, label: id + " · " + primitive(scope[id]!.type).kind })),
    ...[
      "if(",
      "round(",
      "div(",
      "isSome(",
      "orElse(",
      "fold(",
      "match(",
      "len(",
      "trim(",
      "at(",
      "abs(",
      "min(",
      "max(",
    ].map((id) => ({ id, label: id + "…)" })),
  ]
}
export function expressionSource(tree: Expression, scope: ExpressionScope) {
  return check(tree, scope).source
}
