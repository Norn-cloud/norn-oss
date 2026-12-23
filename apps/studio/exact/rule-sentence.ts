import { ExpressionError, formatExpression, parseExpression, type Expression, type ExpressionScope } from "./expression.ts"
import { behaviorText, expressionNotice } from "./behavior-locale.ts"
import type { DraftType } from "./studio-schema.ts"

export type RuleName = { label: string; group: string; system?: boolean; values?: Record<string, string> }
export type RuleScope = {
  types: Record<string, DraftType>
  expected?: DraftType
  targets?: Record<string, DraftType>
  names?: Record<string, RuleName>
  roles?: { id: string; label: string }[]
}
export type RuleChoice = { id: string; label: string; detail: string }
export type RuleWord = {
  id: string
  text: string
  label: string
  value: string
  choices: RuleChoice[]
  literal: string
  typed: string
  template: string
  unit: string
}
export type RuleLine = {
  id: string
  depth: number
  lead: string
  join: RuleWord[]
  words: RuleWord[]
  branch: string
  branches: RuleChoice[]
  add: RuleChoice[]
  remove: string
}
export type RuleAdd = { id: string; label: string; choices: RuleChoice[] }
export type RuleView = {
  kind: "start" | "sentence" | "value" | "formula" | "invalid"
  summary: string
  error: string
  lines: RuleLine[]
  adds: RuleAdd[]
  start: RuleChoice[]
  refs: string[]
}

type Put = (next: Expression) => Expression
type Kind = DraftType["kind"]
const mark = "\u0001"
const node = (op: string, ...args: Expression["args"]): Expression => ({ op, args })
const ref = (name: string) => node("ref", name)
const primitive = (type: DraftType): DraftType => (type.kind === "named" ? primitive(type.inner) : type)
const isTree = (value: unknown): value is Expression => !!value && typeof value === "object" && !Array.isArray(value) && "op" in value
const arg = (e: Expression, index: number) => e.args[index] as Expression
const same = (a: Expression, b: Expression) => formatExpression(a) === formatExpression(b)
const roleTree = (role: string) =>
  node("fold", ref("actor.roles"), node("bool", false), node("or", ref("acc"), node("eq", ref("item"), node("text", role))))
const joins = ["and", "or"]
const comparisons = ["lt", "le", "gt", "ge", "eq", "ne"]
const ordered: Kind[] = ["int", "decimal", "date", "instant", "duration"]
const arithmetic = ["add", "sub", "mul", "div", "round", "neg", "abs", "min", "max", "orElse", "len", "trim"]

const words = {
  en: {
    number: { lt: "is below", le: "is at most", gt: "is above", ge: "is at least", eq: "is", ne: "is not" },
    date: { lt: "is before", le: "is on or before", gt: "is after", ge: "is on or after", eq: "is", ne: "is not" },
    same: "is the same person as", different: "is a different person from", has: "has the role", lacks: "does not have the role",
    filled: "has a value", empty: "has no value", blank: "is blank", written: "is filled in",
    agree: (a: string, b: string) => "“" + a + "” and “" + b + "” are both true or both false",
    differ: (a: string, b: string) => "only one of “" + a + "” and “" + b + "” is true",
    yes: "yes", no: "no", always: "always", never: "never", is: "is", nothing: "nothing",
    and: "and", or: "or", all: "all of these are true", any: "any of these is true", none: "none of these is true", some: "not all of these are true",
    field: "What to check", operator: "How it compares", value: "Compare with", role: "Role", group: "How the group decides", join: "How the conditions join",
    in: "in", blankText: "empty text",
    add: (a: string, b: string) => a + " plus " + b, sub: (a: string, b: string) => a + " minus " + b,
    mul: (a: string, b: string) => a + " times " + b, div: (a: string, b: string) => a + " divided by " + b,
    round: (a: string, b: string) => a + " rounded to " + b + " decimal places", neg: (a: string) => "minus " + a, abs: (a: string) => "the size of " + a,
    min: (a: string, b: string) => "the smaller of " + a + " and " + b, max: (a: string, b: string) => "the larger of " + a + " and " + b,
    orElse: (a: string, b: string) => a + " (or " + b + " when empty)", len: (a: string) => "the length of " + a, trim: (a: string) => a + " without outer spaces",
    if: (a: string, b: string, c: string) => b + " when " + a + ", otherwise " + c, fold: (a: string) => "a calculation over every entry in " + a,
    at: (a: string, b: string) => "entry " + b + " of " + a, match: (a: string, b: string) => "a value chosen by " + a + ": " + b, other: "anything else",
    not: (a: string) => "it is not true that " + a,
  },
  ar: {
    number: { lt: "أقل من", le: "بحد أقصى", gt: "أكبر من", ge: "بحد أدنى", eq: "بقيمة", ne: "بقيمة غير" },
    date: { lt: "قبل", le: "في موعد أقصاه", gt: "بعد", ge: "في موعد لا يسبق", eq: "بتاريخ", ne: "بتاريخ غير" },
    same: "هو الشخص نفسه في", different: "شخص مختلف عن", has: "لديه الدور", lacks: "ليس لديه الدور",
    filled: "مع قيمة مسجلة", empty: "بلا قيمة", blank: "دون نص", written: "مع نص مكتوب",
    agree: (a: string, b: string) => "«" + a + "» و«" + b + "» كلاهما صحيح أو كلاهما غير صحيح",
    differ: (a: string, b: string) => "واحد فقط من «" + a + "» و«" + b + "» صحيح",
    yes: "نعم", no: "لا", always: "دائمًا", never: "أبدًا", is: "هو", nothing: "لا شيء",
    and: "و", or: "أو", all: "كل ما يلي صحيح", any: "أي مما يلي صحيح", none: "لا شيء مما يلي صحيح", some: "ليس كل ما يلي صحيحًا",
    field: "ما الذي يُفحص", operator: "طريقة المقارنة", value: "المقارنة مع", role: "الدور", group: "كيف تقرر المجموعة", join: "كيف ترتبط الشروط",
    in: "بعملة", blankText: "نص فارغ",
    add: (a: string, b: string) => a + " زائد " + b, sub: (a: string, b: string) => a + " ناقص " + b,
    mul: (a: string, b: string) => a + " مضروبًا في " + b, div: (a: string, b: string) => a + " مقسومًا على " + b,
    round: (a: string, b: string) => a + " مقرّبًا إلى " + b + " منازل عشرية", neg: (a: string) => "سالب " + a, abs: (a: string) => "مقدار " + a,
    min: (a: string, b: string) => "الأصغر بين " + a + " و" + b, max: (a: string, b: string) => "الأكبر بين " + a + " و" + b,
    orElse: (a: string, b: string) => a + " (أو " + b + " عند غياب القيمة)", len: (a: string) => "طول " + a, trim: (a: string) => a + " دون المسافات الخارجية",
    if: (a: string, b: string, c: string) => b + " إذا تحقّق أن " + a + "، وإلا " + c, fold: (a: string) => "عملية حسابية على كل عناصر " + a,
    at: (a: string, b: string) => "العنصر " + b + " من " + a, match: (a: string, b: string) => "قيمة يحددها " + a + ": " + b, other: "أي قيمة أخرى",
    not: (a: string) => "ليس صحيحًا أن " + a,
  },
}

function scopeOf(meta: RuleScope): ExpressionScope {
  return Object.fromEntries(Object.entries(meta.types).map(([name, type]) => [name, { type, source: name }]))
}
const readable = (name: string) => {
  const text = name.replace(/^input\./, "").split(".").at(-1)!.replaceAll("_", " ")
  return text.charAt(0).toUpperCase() + text.slice(1)
}
function spine(e: Expression, op: string): Expression[] {
  return e.op === op ? [...spine(arg(e, 0), op), arg(e, 1)] : [e]
}
const joined = (op: string, items: Expression[]) => items.reduce((left, right) => node(op, left, right))
function references(e: Expression, into = new Set<string>()) {
  if (e.op === "ref") into.add(String(e.args[0]))
  for (const value of e.args) if (isTree(value)) references(value, into)
  return into
}

function phrases(meta: RuleScope, locale: string) {
  const arabic = locale.startsWith("ar")
  const t = arabic ? words.ar : words.en
  const name = (key: string) => {
    const known = meta.names?.[key]
    return known ? (known.system ? behaviorText(known.label, locale) : known.label) : readable(key)
  }
  const spoken = (key: string) => {
    const text = name(key)
    return arabic || /^.[A-Z\d]/.test(text) || (text.length === 1) ? text : text.charAt(0).toLowerCase() + text.slice(1)
  }
  const group = (key: string) => {
    const known = meta.names?.[key]
    return known ? behaviorText(known.group, locale) : ""
  }
  const typeOf = (e: Expression): DraftType | undefined => {
    if (e.op === "ref") {
      const type = meta.types[String(e.args[0])]
      return type && primitive(type)
    }
    if (e.op === "orElse") {
      const type = typeOf(arg(e, 0))
      return type?.kind === "option" ? primitive(type.inner) : type
    }
    if (e.op === "len") return { kind: "int", lo: 0, hi: Number.MAX_SAFE_INTEGER }
    if (["neg", "abs", "add", "sub", "mul", "min", "max", "div", "round", "trim"].includes(e.op)) {
      const [a, b] = [typeOf(arg(e, 0)), isTree(e.args[1]) ? typeOf(arg(e, 1)) : undefined]
      return e.op === "div" || e.op === "round" ? { kind: "decimal", scale: Number(isTree(e.args.at(-2)) ? (e.args.at(-2) as Expression).args[0] : 2), lo: "0", hi: "0" } :
        a?.kind === "int" && b?.kind === "decimal" ? b : a
    }
    if (e.op === "int") return { kind: "int", lo: 0, hi: 0 }
    if (e.op === "dec") return { kind: "decimal", scale: String(e.args[0]).split(".")[1]?.length ?? 0, lo: "0", hi: "0" }
    if (e.op === "bool") return { kind: "bool" }
    if (e.op === "text") return { kind: "text", maxBytes: 65535 }
    return undefined
  }
  const comparison = (op: string, type: DraftType | undefined) =>
    (type?.kind === "date" || type?.kind === "instant" ? t.date : t.number)[op as keyof typeof t.number]
  const valueName = (e: Expression, beside?: Expression) => {
    const raw = String(e.args[0])
    if (beside?.op !== "ref") return raw
    const known = meta.names?.[String(beside.args[0])]?.values?.[raw]
    return known ?? (typeOf(beside)?.kind === "enum" ? readable(raw) : raw)
  }
  const role = (e: Expression) => {
    if (e.op !== "fold" || !isTree(e.args[2]) || arg(e, 2).op !== "or") return
    const test = arg(arg(e, 2), 1)
    const id = test?.op === "eq" && isTree(test.args[1]) && arg(test, 1).op === "text" ? String(arg(test, 1).args[0]) : undefined
    return id !== undefined && same(e, roleTree(id)) ? id : undefined
  }
  const roleName = (id: string) => behaviorText(meta.roles?.find((r) => r.id === id)?.label ?? readable(id), locale)
  const describe = (e: Expression, beside?: Expression, nested = false): string => {
    const show = (i: number, other?: Expression) => describe(arg(e, i), other, true)
    if (e.op === "ref") return spoken(String(e.args[0]))
    if (e.op === "int" || e.op === "dec") return String(e.args[0])
    if (e.op === "bool") return beside ? (e.args[0] ? t.yes : t.no) : e.args[0] ? t.always : t.never
    if (e.op === "text") return e.args[0] === "" ? t.blankText : valueName(e, beside)
    if (e.op === "null") return t.nothing
    if (joins.includes(e.op)) {
      const text = spine(e, e.op).map((item) => describe(item, undefined, true)).join(" " + t[e.op as "and"] + " ")
      return nested ? "(" + text + ")" : text
    }
    if (e.op === "isSome") return show(0) + " " + t.filled
    if (e.op === "not") {
      const inner = arg(e, 0)
      const id = role(inner)
      if (id !== undefined) return spoken("actor") + " " + t.lacks + " " + roleName(id)
      if (inner.op === "isSome") return describe(arg(inner, 0), undefined, true) + " " + t.empty
      if (inner.op === "ref") return describe(inner) + " " + t.is + " " + t.no
      return t.not(describe(inner, undefined, true))
    }
    const id = role(e)
    if (id !== undefined) return spoken("actor") + " " + t.has + " " + roleName(id)
    if (comparisons.includes(e.op)) {
      const [left, right] = [arg(e, 0), arg(e, 1)]
      const blank = blankTest(e)
      if (blank) return describe(blank.field) + " " + (blank.blank ? t.blank : t.written)
      if (right.op === "null") return describe(left) + " " + (e.op === "eq" ? t.empty : t.filled)
      const person = [left, right].find((x) => x.op === "ref" && x.args[0] === "actor")
      if (person && ["eq", "ne"].includes(e.op) && (person === left ? right : left).op !== "text")
        return spoken("actor") + " " + (e.op === "eq" ? t.same : t.different) + " " + describe(person === left ? right : left)
      const claim = (x: Expression) => [...comparisons, ...joins, "not", "isSome"].includes(x.op)
      if (["eq", "ne"].includes(e.op) && claim(left) && claim(right)) return (e.op === "eq" ? t.agree : t.differ)(show(0), show(1))
      const unit = unitOf(left)
      return describe(left, right, true) + " " + comparison(e.op, typeOf(left)) + " " + describe(right, left, true) + (unit && right.op !== "ref" ? " " + unit : "")
    }
    if (e.op === "round" || (e.op === "div" && e.args.length === 4))
      return e.op === "round" ? t.round(show(0), show(1)) : t.div(show(0), show(1))
    if (["add", "sub", "mul", "div", "min", "max", "orElse", "at"].includes(e.op))
      return (t[e.op as "add"])(show(0), show(1, e.op === "orElse" ? arg(e, 0) : undefined))
    if (["neg", "abs", "len", "trim"].includes(e.op)) return e.op === "neg" && ["int", "dec"].includes(arg(e, 0).op) ? "-" + show(0) : (t[e.op as "abs"])(show(0))
    if (e.op === "if") return t.if(show(0), describe(arg(e, 1), ref("")), describe(arg(e, 2), ref("")))
    if (e.op === "fold") return t.fold(show(0))
    if (e.op === "match")
      return t.match(show(0), e.args.slice(1).map((a) => {
        const [pattern, value] = [arg(a as Expression, 0), arg(a as Expression, 1)]
        const left = pattern.op === "pattern:is" ? valueName(pattern, arg(e, 0)) : pattern.op === "pattern:none" ? t.nothing : t.other
        return left + " → " + describe(value, ref(""))
      }).join(arabic ? "، " : ", "))
    return formatExpression(e)
  }
  const unitOf = (e: Expression) => {
    const type = typeOf(e)
    if (type?.kind !== "decimal" || e.op !== "ref") return ""
    if (type.unit) return type.unit.code
    if (!type.currencySource) return ""
    const path = String(e.args[0]).split(".").slice(0, -1)
    return t.in + " " + spoken([...path, ...(type.currencySource.links ?? []), type.currencySource.property].join("."))
  }
  return { t, name, spoken, group, typeOf, comparison, describe, role, roleName, unitOf, valueName }
}

function blankTest(e: Expression) {
  const length = isTree(e.args[0]) ? arg(e, 0) : undefined
  const zero = isTree(e.args[1]) ? arg(e, 1) : undefined
  if (length?.op !== "len" || arg(length, 0).op !== "trim" || arg(arg(length, 0), 0).op !== "ref" || zero?.op !== "int" || zero.args[0] !== 0) return
  if (!["eq", "ne", "gt"].includes(e.op)) return
  return { field: arg(arg(length, 0), 0), blank: e.op === "eq" }
}
const blankTree = (field: Expression, blank: boolean) => node(blank ? "eq" : "gt", node("len", node("trim", field)), node("int", 0))
const simple = (e: Expression): boolean =>
  ["ref", "int", "dec", "text", "bool", "null"].includes(e.op) || (arithmetic.includes(e.op) && e.args.every((x) => isTree(x) && simple(x)))

export function describeRule(formula: Expression, meta: RuleScope, locale: string) {
  const text = phrases(meta, locale).describe(formula)
  return text.charAt(0).toUpperCase() + text.slice(1)
}

export function ruleTree(formula: string, meta: RuleScope, target = "") {
  return parseExpression(formula, scopeOf(meta), meta.targets?.[target] ?? meta.expected)
}

export function ruleSentence(formula: string, meta: RuleScope, locale: string, target = ""): RuleView {
  const p = phrases(meta, locale)
  const { t } = p
  const view = (kind: RuleView["kind"], more: Partial<RuleView> = {}): RuleView =>
    ({ kind, summary: "", error: "", lines: [], adds: [], start: [], refs: [], ...more })
  const keys = Object.keys(meta.types)
  const kindOf = (key: string) => primitive(meta.types[key]!)
  const choice = (tree: Expression, label: string, detail = ""): RuleChoice => ({ id: formatExpression(tree), label, detail })
  const comparable = (type: DraftType, key: string) => {
    const other = kindOf(key)
    if (type.kind === "enum") return other.kind === "enum" && JSON.stringify(other.values) === JSON.stringify(type.values)
    return other.kind === type.kind || (type.kind === "decimal" && other.kind === "int")
  }
  const peers = (left: Expression, type: DraftType) => keys.filter((key) => !same(left, ref(key)) && comparable(type, key))
  function fallback(left: Expression, type: DraftType): Expression | undefined {
    if (type.kind === "int") return node("int", 0)
    if (type.kind === "decimal") return node("dec", "0." + "0".repeat(Math.max(1, type.scale)))
    if (type.kind === "enum") return node("text", type.values[0] ?? "")
    if (type.kind === "bool") return node("bool", true)
    if (type.kind === "date" && meta.types.today && !same(left, ref("today"))) return ref("today")
    if (type.kind === "instant" && meta.types.now && !same(left, ref("now"))) return ref("now")
    const [peer] = peers(left, type)
    return peer ? ref(peer) : type.kind === "text" ? node("text", "") : undefined
  }
  function begin(key: string): Expression | undefined {
    const left = ref(key), type = kindOf(key)
    if (type.kind === "bool") return left
    if (type.kind === "option") return node("isSome", left)
    if (key === "actor") {
      const person = keys.find((k) => k !== "actor" && kindOf(k).kind === "text")
      return person ? node("eq", left, ref(person)) : meta.roles?.[0] ? roleTree(meta.roles[0].id) : undefined
    }
    if (type.kind === "text") return node("eq", left, node("text", ""))
    if (type.kind === "list" || type.kind === "record") return key === "actor.roles" || type.kind === "record" ? undefined : node("eq", node("len", left), node("int", 0))
    const right = fallback(left, type)
    return right && node(ordered.includes(type.kind) ? "lt" : "eq", left, right)
  }
  const starts = (wrap: Put) => keys.flatMap((key) => {
    const tree = begin(key)
    return tree ? [choice(wrap(tree), p.name(key), p.group(key))] : []
  })
  if (!formula.trim()) return view("start", { start: starts((e) => e) })
  let root: Expression
  try {
    root = ruleTree(formula, meta, target)
  } catch (error) {
    const span = error instanceof ExpressionError ? " [" + (error.start + 1) + "–" + Math.max(error.end, error.start + 1) + "] " + formula.slice(error.start, error.end) : ""
    return view("invalid", { error: expressionNotice(error instanceof Error ? error.message : String(error), locale) + span })
  }
  const refs = [...references(root)]
  const summary = p.describe(root)
  const plain = (id: string, text: string): RuleWord => ({ id, text, label: "", value: "", choices: [], literal: "", typed: "", template: "", unit: "" })
  const pick = (id: string, text: string, label: string, value: Expression, choices: RuleChoice[], more: Partial<RuleWord> = {}): RuleWord => {
    const current = formatExpression(value)
    return { ...plain(id, text), label, value: current, choices: choices.some((c) => c.id === current) ? choices : [{ id: current, label: text, detail: "" }, ...choices], ...more }
  }
  function valueWord(id: string, value: Expression, left: Expression | undefined, type: DraftType, put: Put): RuleWord {
    const whole = put(value)
    const compared = left ?? node("null")
    const choices: RuleChoice[] = []
    if (type.kind === "enum")
      for (const v of type.values) choices.push(choice(put(node("text", v)), p.valueName(node("text", v), left ?? node("null")) || readable(v)))
    if (type.kind === "bool") choices.push(choice(put(node("bool", true)), t.yes), choice(put(node("bool", false)), t.no))
    for (const key of peers(compared, type)) choices.push(choice(put(ref(key)), p.name(key), p.group(key)))
    const literal = type.kind === "int" ? "int" : type.kind === "decimal" ? "dec:" + type.scale : type.kind === "text" ? "text" : ""
    const negative = value.op === "neg" && ["int", "dec"].includes(arg(value, 0).op)
    const typed = negative ? "-" + arg(value, 0).args[0] : ["int", "dec", "text"].includes(value.op) && literal ? String(value.args[0]) : ""
    const text = p.describe(value, left ?? ref(""))
    const listed = literal && (typed || value.op === "text")
    const word = { ...plain(id, text), label: t.value, value: formatExpression(whole), choices, literal, typed, template: literal ? formatExpression(put(ref(mark))) : "", unit: left && value.op !== "ref" ? p.unitOf(left) : "" }
    return listed || choices.some((c) => c.id === word.value) ? word : { ...word, choices: [{ id: word.value, label: text, detail: "" }, ...choices] }
  }
  function atom(e: Expression, put: Put, id: string): RuleWord[] | undefined {
    const whole = put(e)
    const field = (text: string, left?: Expression, keep?: (left: Expression) => Expression) => {
      const type = left && p.typeOf(left)
      const current = left?.op === "ref" ? String(left.args[0]) : ""
      const choices = keys.flatMap((key) => {
        const next = key === current ? e : keep && type && key !== "actor" && current !== "actor" && comparable(type, key) && kindOf(key).kind === type.kind ? keep(ref(key)) : begin(key)
        return next ? [choice(put(next), p.name(key), p.group(key))] : []
      })
      return pick(id + "/field", text, t.field, whole, choices)
    }
    const operator = (text: string, options: [string, Expression | undefined][]) =>
      pick(id + "/operator", text, t.operator, whole, options.flatMap(([label, tree]) => (tree ? [choice(put(tree), label)] : [])))
    const negated = e.op === "not" ? arg(e, 0) : undefined
    const role = p.role(negated ?? e)
    const people = (): [string, Expression | undefined][] => {
      const person = keys.find((k) => k !== "actor" && kindOf(k).kind === "text")
      const first = role ?? meta.roles?.[0]?.id
      const right = comparisons.includes(e.op) ? (isActor(arg(e, 0)) ? arg(e, 1) : arg(e, 0)) : person ? ref(person) : undefined
      return [
        [t.same, right && (e.op === "eq" ? e : node("eq", ref("actor"), right))],
        [t.different, right && (e.op === "ne" ? e : node("ne", ref("actor"), right))],
        [t.has, first === undefined ? undefined : !negated && role !== undefined ? e : roleTree(first)],
        [t.lacks, first === undefined ? undefined : negated && role !== undefined ? e : node("not", roleTree(first))],
      ]
    }
    if (role !== undefined) {
      const roles = [...(meta.roles ?? [])]
      const build = (r: string) => (negated ? node("not", roleTree(r)) : roleTree(r))
      return [field(p.spoken("actor"), ref("actor")), operator(negated ? t.lacks : t.has, people()),
        pick(id + "/value", p.roleName(role), t.role, whole, roles.map((r) => choice(put(build(r.id)), p.roleName(r.id))))]
    }
    if (e.op === "bool") return [pick(id + "/field", p.describe(e), t.field, whole, starts(put))]
    const target = negated ?? e
    const optional = (value: Expression, type: DraftType, filled: Expression, empty: Expression): [string, Expression | undefined][] => {
      const inner = type.kind === "option" ? primitive(type.inner) : type
      const literal = fallback(value, inner)
      const list: [string, Expression | undefined][] = [[t.filled, filled], [t.empty, empty]]
      if (type.kind === "option" && !["list", "record", "option"].includes(inner.kind))
        list.push([p.comparison("eq", inner), literal && node("eq", value, literal)], [p.comparison("ne", inner), literal && node("ne", value, literal)])
      return list
    }
    if (target.op === "isSome" && simple(arg(target, 0))) {
      const value = arg(target, 0), type = p.typeOf(value) ?? { kind: "option", inner: { kind: "bool" } }
      const has = node("isSome", value)
      return [field(p.describe(value), value, (left) => (negated ? node("not", node("isSome", left)) : node("isSome", left))),
        operator(negated ? t.empty : t.filled, optional(value, type, negated ? has : e, negated ? e : node("not", has)))]
    }
    if (target.op === "ref" && p.typeOf(target)?.kind === "bool")
      return [field(p.describe(target), target, (left) => (negated ? node("not", left) : left)), plain(id + "/is", t.is),
        pick(id + "/value", negated ? t.no : t.yes, t.value, whole, [choice(put(target), t.yes), choice(put(negated ? e : node("not", target)), t.no)])]
    if (negated || !comparisons.includes(e.op)) return
    const [left, right] = [arg(e, 0), arg(e, 1)]
    if (!simple(left) || !simple(right)) return
    const textual = (value: Expression): [string, Expression | undefined][] => [
      [t.number.eq, node("eq", value, node("text", ""))], [t.number.ne, node("ne", value, node("text", ""))],
      [t.blank, blankTree(value, true)], [t.written, blankTree(value, false)],
    ]
    const blank = blankTest(e)
    if (blank) {
      const options = textual(blank.field)
      options[blank.blank ? 2 : 3]![1] = e
      return [field(p.describe(blank.field), blank.field, (next) => blankTree(next, blank.blank)), operator(blank.blank ? t.blank : t.written, options)]
    }
    const [leftActor, rightActor] = [isActor(left), isActor(right)]
    if ((leftActor || rightActor) && ["eq", "ne"].includes(e.op) && (leftActor ? right : left).op !== "text") {
      const other = leftActor ? right : left
      const build = (value: Expression) => (leftActor ? node(e.op, left, value) : node(e.op, value, right))
      const persons = keys.filter((k) => k !== "actor" && kindOf(k).kind === "text")
      return [field(p.spoken("actor"), ref("actor")), operator(e.op === "eq" ? t.same : t.different, people()),
        pick(id + "/value", p.describe(other), t.value, whole, persons.map((k) => choice(put(same(ref(k), other) ? e : build(ref(k))), p.name(k), p.group(k))))]
    }
    const type = p.typeOf(left)
    if (!type) return
    const current = String(left.args[0])
    const head = field(p.describe(left, right), left, (next) => node(e.op, next, right))
    const swap = (op: string) => (op === e.op ? e : node(op, left, right))
    if (type.kind === "option") {
      const inner = primitive(type.inner)
      const isNull = right.op === "null"
      const options = optional(left, type, isNull && e.op === "ne" ? e : node("isSome", left), isNull && e.op === "eq" ? e : node("not", node("isSome", left)))
      if (isNull) return [head, operator(e.op === "eq" ? t.empty : t.filled, options)]
      options[2]![1] = swap("eq")
      options[3]![1] = swap("ne")
      return [head, operator(p.comparison(e.op, inner), options), valueWord(id + "/value", right, left, inner, (next) => put(node(e.op, left, next)))]
    }
    const options = (ordered.includes(type.kind) ? comparisons : ["eq", "ne"]).map((op): [string, Expression] => [p.comparison(op, type), swap(op)])
    const all = type.kind === "text" && left.op === "ref" && current ? [...options, ...textual(left).slice(2)] : options
    return [head, operator(p.comparison(e.op, type), all), valueWord(id + "/value", right, left, type, (next) => put(node(e.op, left, next)))]
  }
  function lines(e: Expression, put: Put, id: string, depth: number, outer: string, remove?: string): RuleLine[] | undefined {
    const negated = e.op === "not" && joins.includes(arg(e, 0).op)
    const inner = negated ? arg(e, 0) : e
    const base = { id, depth, lead: "", join: [], branch: "", branches: [], add: [], remove: remove ?? "" }
    if (!joins.includes(inner.op)) {
      const parts = atom(e, put, id)
      const other = outer === "or" ? "and" : "or"
      return parts && [{ ...base, words: parts, ...(outer ? { branch: t[other], branches: starts((next) => put(node(other, e, next))) } : {}) }]
    }
    const items = spine(inner, inner.op)
    const wrap = (tree: Expression) => (negated ? node("not", tree) : tree)
    const rows = items.map((item, i) => lines(item, (next) => put(wrap(joined(inner.op, items.map((x, j) => (j === i ? next : x))))), id + "." + i,
      depth === 0 && !negated && outer === "" ? 0 : depth + 1, inner.op, formatExpression(put(wrap(joined(inner.op, items.filter((_, j) => j !== i)))))))
    if (rows.some((row) => !row)) return
    if (depth === 0 && !negated && outer === "") {
      const swapped = (op: string) => put(op === inner.op ? e : joined(op, items))
      return rows.flatMap((row, i) => row!.map((line, n) => (n === 0 && i > 0
        ? { ...line, join: [pick(id + "." + i + "/join", t[inner.op as "and"], t.join, put(e), joins.map((op) => choice(swapped(op), t[op as "and"])))] } : line)))
    }
    const kind = (op: string, not: boolean) => put(op === inner.op && not === negated ? e : not ? node("not", joined(op, items)) : joined(op, items))
    const decide = pick(id + "/group", t[negated ? (inner.op === "or" ? "none" : "some") : inner.op === "or" ? "any" : "all"], t.group, put(e),
      [choice(kind("and", false), t.all), choice(kind("or", false), t.any), choice(kind("or", true), t.none), choice(kind("and", true), t.some)])
    return [{ ...base, words: [decide] }, ...rows.flatMap((row) => row!),
      { ...base, id: id + "/+", depth: depth + 1, words: [], remove: "", add: starts((next) => put(wrap(node(inner.op, inner, next)))) }]
  }
  const expected = primitive(meta.targets?.[target] ?? meta.expected ?? { kind: "bool" })
  if (expected.kind !== "bool" || meta.targets) {
    const inner = expected.kind === "option" ? primitive(expected.inner) : expected
    if (!simple(root) || ["list", "record", "option"].includes(inner.kind)) return view("formula", { summary, refs })
    return view("value", { summary, refs, lines: [{ id: "v", depth: 0, lead: "", join: [], words: [valueWord("v/value", root, undefined, inner, (next) => next)], branch: "", branches: [], add: [], remove: "" }] })
  }
  const body = lines(root, (next) => next, "c", 0, "", "")
  if (!body) return view("formula", { summary, refs })
  const adds = joins.map((op) => ({ id: op, label: t[op as "and"], choices: starts((next) => node(op, root, next)) }))
  return view("sentence", { summary, refs, lines: body, adds })
}
const isActor = (e: Expression) => e.op === "ref" && e.args[0] === "actor"

const digits = (text: string) => text.replace(/[٠-٩]/g, (d) => String("٠١٢٣٤٥٦٧٨٩".indexOf(d))).replace("٫", ".").trim()
export function ruleValue(template: string, literal: string, typed: string, locale: string) {
  const done = (value: string) => ({ value: template.replace(mark, () => value), error: "" })
  const fail = (message: string) => ({ value: "", error: behaviorText(message, locale) })
  if (literal === "text") return done(JSON.stringify(typed))
  const [, sign, whole, part = ""] = /^([-−]?)(\d{1,15})(?:\.(\d+))?$/.exec(digits(typed)) ?? []
  if (whole === undefined) return fail("Enter a number.")
  const scale = literal === "int" ? 0 : Number(literal.slice(4))
  if (part.length > scale && !/^0*$/.test(part.slice(scale))) return fail(scale === 0 ? "Enter a whole number." : "Use fewer decimal places.")
  const number = literal === "int" || scale === 0 ? String(Number(whole)) : Number(whole) + "." + part.slice(0, scale).padEnd(scale, "0")
  return done(sign ? "neg(" + number + ")" : number)
}

type Offered = RuleChoice & { next: string }
const offered = (choices: RuleChoice[], current?: { value: string; text: string }): Offered[] =>
  choices.map((c, i) => ({ id: String.fromCharCode(0xe000 + i), label: current && c.id === current.value ? current.text : c.label, detail: c.detail, next: c.id }))
function offeredWord(word: RuleWord) {
  const choices = offered(word.choices, word)
  return { ...word, choices, value: choices.find((c) => c.next === word.value)?.id ?? word.typed }
}
const offeredView = (rule: RuleView) => ({
  ...rule,
  start: offered(rule.start),
  adds: rule.adds.map((add) => ({ ...add, choices: offered(add.choices) })),
  lines: rule.lines.map((line) => ({ ...line, join: line.join.map(offeredWord), words: line.words.map(offeredWord), branches: offered(line.branches), add: offered(line.add) })),
})

export function ruleView(locale: string, fields: { key: string; value: string }[], terms: { id: string; kind: string }[], target: string) {
  return { rules: fields.map((field) => ({
    key: field.key,
    ...offeredView(ruleSentence(field.value, JSON.parse(terms.find((term) => term.id === field.key)?.kind || "{}") as RuleScope, locale, target)),
  })) }
}
