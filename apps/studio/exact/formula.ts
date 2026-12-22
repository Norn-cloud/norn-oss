import type { AppField } from "./blueprint.ts"
import { currencyDigits, isCurrency, money } from "./work-items.ts"

export type FormulaOp = "add" | "sub" | "mul"
export type Formula = string | { op: FormulaOp; left: Formula; right: Formula }
export type MeasureKind = "text" | "int" | "bool" | "date" | "money" | "decimal"
export type MeasureValue = { id: string; label: string; arabic: string }
export type Measure = { key: string; label: string; kind: MeasureKind; required: boolean; scale: number; currency: string; formula: string; lo: string; hi: string; values?: MeasureValue[] }
export type Exact = { units: bigint; scale: number }

const signs = { add: "+", sub: "-", mul: "*" } as const
const words = { add: "+", sub: "−", mul: "×" } as const
const rank = { add: 1, sub: 1, mul: 2 } as const
const deepest = 6
export const recordCurrency = "@record"

export const numeric = (kind: string) => kind === "int" || kind === "money" || kind === "decimal"

export function parseFormula(text: string): Formula {
  const tokens = text.match(/[a-z][a-z0-9_]*|[-+*()]|\S/g) ?? []
  let at = 0
  const fail = (): never => { throw Error("This calculation cannot be read. Choose its two parts again.") }
  const atom = (depth: number): Formula => {
    const token = tokens[at++]
    if (token === undefined || depth > deepest) return fail()
    if (token === "(") {
      const inner = sum(depth + 1)
      return tokens[at++] === ")" ? inner : fail()
    }
    return /^[a-z]/.test(token) ? token : fail()
  }
  const chain = (next: (depth: number) => Formula, ops: Readonly<Record<string, FormulaOp>>) => (depth: number): Formula => {
    let left = next(depth)
    for (let op = ops[tokens[at] ?? ""]; op; op = ops[tokens[at] ?? ""]) {
      at++
      left = { op, left, right: next(depth) }
    }
    return left
  }
  const product = chain(atom, { "*": "mul" })
  const sum = chain(product, { "+": "add", "-": "sub" })
  const tree = sum(0)
  return at === tokens.length ? tree : fail()
}

function written(tree: Formula, name: (key: string) => string, sign: Readonly<Record<FormulaOp, string>>): string {
  if (typeof tree === "string") return name(tree)
  const side = (part: Formula, right: boolean) => {
    const text = written(part, name, sign)
    return typeof part === "object" && (rank[part.op] < rank[tree.op] || (right && rank[part.op] === rank[tree.op])) ? "(" + text + ")" : text
  }
  return side(tree.left, false) + " " + sign[tree.op] + " " + side(tree.right, true)
}

export const formulaText = (tree: Formula) => written(tree, key => key, signs)
export function formulaWords(tree: Formula, name: (key: string) => string) {
  let first = true
  return written(tree, key => {
    const word = name(key), shown = first ? word : word.replace(/^[A-Z](?=[a-z\s])/, letter => letter.toLowerCase())
    first = false
    return shown
  }, words)
}
export const formulaKeys = (tree: Formula): string[] => typeof tree === "string" ? [tree] : [...new Set([...formulaKeys(tree.left), ...formulaKeys(tree.right)])]

export function sameFormula(tree: Formula): string {
  if (typeof tree === "string") return tree
  const parts = [sameFormula(tree.left), sameFormula(tree.right)]
  return tree.op + "(" + (tree.op === "sub" ? parts : parts.sort()).join(",") + ")"
}

export const fieldMeasures = (fields: readonly AppField[]): Measure[] => fields.map(({ key, label, kind, required }) => ({
  key, label, kind, required, scale: 0, currency: "", formula: "", lo: kind === "int" ? "-1000000000" : "", hi: kind === "int" ? "1000000000" : "" }))

export const compared = ({ field, other, value }: { field: string; other?: boolean | undefined; value: string }) => [...new Set([field, ...(other ? [value] : [])].flatMap(text => formulaKeys(parseFormula(text))))]

const unit = (currency: string) => currency === recordCurrency ? "the record’s own currency" : currency

function together(left: Measure, right: Measure, verb: string) {
  const pair = "“" + left.label + "” and “" + right.label + "”"
  if (left.kind === "money" !== (right.kind === "money")) throw Error("One of " + pair + " is an amount of money and the other is a plain number, so they cannot be " + verb + ".")
  if (left.currency !== right.currency) throw Error("“" + left.label + "” is in " + unit(left.currency) + " and “" + right.label + "” is in " + unit(right.currency) + ". Amounts in different currencies cannot be " + verb + ".")
}

const widest = 9n * 10n ** 18n
function span(op: FormulaOp, left: Measure, right: Measure) {
  const [a, b, c, d] = [left.lo, left.hi, right.lo, right.hi].map(exactValue)
  if (!a || !b || !c || !d) return { lo: "", hi: "" }
  const ends = op === "add" ? [a.units + c.units, b.units + d.units] : op === "sub" ? [a.units - d.units, b.units - c.units] : [a, b].flatMap(one => [c, d].map(two => one.units * two.units))
  const lo = ends.reduce((least, end) => end < least ? end : least), hi = ends.reduce((most, end) => end > most ? end : most)
  if (lo < -widest || hi > widest) throw Error("This calculation can grow too large to be exact. Use fewer fields.")
  return { lo: String(lo), hi: String(hi) }
}

export function measureOf(tree: Formula, fields: ReadonlyMap<string, Measure>): Measure {
  if (typeof tree === "string") {
    const field = fields.get(tree)
    if (!field) throw Error("The field “" + tree + "” is no longer in this model.")
    return field
  }
  const left = measureOf(tree.left, fields), right = measureOf(tree.right, fields)
  for (const part of [left, right]) if (!numeric(part.kind)) throw Error("“" + part.label + "” is not a number or an amount, so it cannot be used in a calculation.")
  const shown = tree.op === "mul" && left.kind === "money" && right.kind !== "money" ? { ...tree, left: tree.right, right: tree.left } : tree
  const known = { key: formulaText(tree), label: formulaWords(shown, key => fields.get(key)?.label ?? key), required: true, formula: formulaText(tree), lo: "", hi: "" }
  if (left.kind === "int" && right.kind === "int") return { ...known, ...span(tree.op, left, right), kind: "int", scale: 0, currency: "" }
  if (tree.op === "mul") {
    if (left.kind === "money" && right.kind === "money") throw Error("“" + left.label + "” and “" + right.label + "” are both amounts of money. Multiply an amount by a plain number.")
    const paid = left.kind === "money" ? left : right
    return { ...known, kind: paid.kind === "money" ? "money" : "decimal", scale: left.scale + right.scale, currency: paid.currency }
  }
  together(left, right, tree.op === "add" ? "added" : "subtracted")
  return { ...known, kind: left.kind === "money" ? "money" : "decimal", scale: Math.max(left.scale, right.scale), currency: left.currency }
}

export function comparableMeasures(left: Measure, right: Measure) {
  if (left.key === right.key) throw Error("Compare “" + left.label + "” with something else. A value always equals itself.")
  if (numeric(left.kind) && numeric(right.kind)) return together(left, right, "compared")
  if (left.kind !== right.kind) throw Error("“" + left.label + "” and “" + right.label + "” hold different kinds of value, so they cannot be compared.")
}

export function exactValue(value: unknown): Exact | undefined {
  const text = typeof value === "number" ? (Number.isSafeInteger(value) ? String(value) : "") : typeof value === "string" ? value : ""
  const match = /^(-?)(\d+)(?:\.(\d+))?$/.exec(text)
  if (!match) return undefined
  const fraction = match[3] ?? "", size = BigInt(match[2]! + fraction)
  return { units: match[1] ? -size : size, scale: fraction.length }
}

export function exactText({ units, scale }: Exact): string {
  const digits = (units < 0n ? -units : units).toString().padStart(scale + 1, "0")
  return (units < 0n ? "-" : "") + digits.slice(0, digits.length - scale) + (scale ? "." + digits.slice(digits.length - scale) : "")
}

export const atScale = (value: Exact, scale: number) => scale >= value.scale ? value.units * 10n ** BigInt(scale - value.scale) : undefined

export function compareExact(left: Exact, right: Exact): number {
  const scale = Math.max(left.scale, right.scale), a = atScale(left, scale)!, b = atScale(right, scale)!
  return a < b ? -1 : a > b ? 1 : 0
}

export function calculate(tree: Formula, read: (key: string) => unknown): Exact | undefined {
  if (typeof tree === "string") return exactValue(read(tree))
  const left = calculate(tree.left, read), right = calculate(tree.right, read)
  if (!left || !right) return undefined
  if (tree.op === "mul") return { units: left.units * right.units, scale: left.scale + right.scale }
  const scale = Math.max(left.scale, right.scale), a = atScale(left, scale)!, b = atScale(right, scale)!
  return { units: tree.op === "add" ? a + b : a - b, scale }
}

const grouped = (digits: string) => digits.replace(/\B(?=(\d{3})+(?!\d))/g, ",")

export function amountText(measure: Pick<Measure, "kind" | "scale" | "currency">, value: string): string {
  const exact = exactValue(value)
  if (!exact) return value
  if (measure.kind === "money" && isCurrency(measure.currency)) {
    const minor = trimmed(exact, currencyDigits(measure.currency))
    if (minor.scale === currencyDigits(measure.currency)) return money(minor.units, measure.currency)
    return (measure.currency === "USD" ? "$" : measure.currency + "\u00a0") + plain(minor)
  }
  return plain(measure.kind === "money" ? trimmed(exact, 2) : exact)
}

function trimmed(value: Exact, least: number): Exact {
  let { units, scale } = value
  while (scale > least && units % 10n === 0n) { units /= 10n; scale-- }
  return { units: units * 10n ** BigInt(Math.max(0, least - scale)), scale: Math.max(scale, least) }
}

function plain(value: Exact) {
  const [whole = "", fraction] = exactText(value).replace(/^-/, "").split(".")
  return (value.units < 0n ? "\u2212" : "") + grouped(whole) + (fraction ? "." + fraction : "")
}

const symbols: Readonly<Record<string, string>> = { "$": "USD", "US$": "USD", "€": "EUR", "£": "GBP", "¥": "JPY", "₹": "INR", "E£": "EGP", "₺": "TRY", "﷼": "SAR" }

export function typedAmount(measure: Measure, typed: string): string {
  const { label, currency } = measure
  const digits = typed.replace(/[\u0660-\u0669]/g, digit => String(digit.charCodeAt(0) - 0x660)).replace(/[\u200e\u200f\u2066-\u2069]/g, "").replace(/\u066b/g, ".").replace(/[\u2212\u2013]/g, "-").trim()
  const match = /^([-+]?)\s*([^\d\s.,+-]{0,4})\s*([-+]?)\s*(\d[\d\s,\u066c\u060c]*(?:\.\d+)?|\.\d+)\s*([^\d\s.,+-]{0,4})$/u.exec(digits)
  const example = measure.kind === "int" ? "500" : amountText(measure, "500.00")
  if (!match || (match[1] && match[3])) throw Error((measure.kind === "money" ? "Enter an amount for " : measure.kind === "int" ? "Enter a whole number for " : "Enter a number for ") + label + ", such as " + example + ".")
  const marks = [match[2]!, match[5]!].filter(Boolean)
  if (marks.length) {
    const named = [...new Set(marks.map(mark => symbols[mark] ?? mark.toUpperCase()))]
    if (measure.kind !== "money") throw Error(label + " is a number, not an amount of money. Enter it without a currency.")
    if (named.length > 1 || !isCurrency(named[0])) throw Error("Use one currency code, such as USD, or leave it out.")
    if (currency === recordCurrency) throw Error(label + " uses each record’s own currency, so one fixed currency cannot be its limit. Refuse other currencies in a rule first.")
    if (named[0] !== currency) throw Error(label + " is in " + currency + ", so it cannot be compared with an amount in " + named[0] + ".")
  }
  const parsed = exactValue(match[4]!.replace(/[\s,\u066c\u060c]/g, "").replace(/^\./, "0."))!
  const { units, scale } = trimmed(parsed, measure.scale)
  if (scale > measure.scale) throw Error(measure.scale ? "Use at most " + measure.scale + " decimal places for " + label + "." : "Enter a whole number for " + label + ", such as " + example + ".")
  if (units > 10n ** 18n) throw Error("Use a smaller number for " + label + ".")
  const value = { units: (match[1] || match[3]) === "-" ? -units : units, scale }, low = exactValue(measure.lo), high = exactValue(measure.hi)
  if ((low && compareExact(value, low) < 0) || (high && compareExact(value, high) > 0))
    throw Error("Use a number from " + amountText(measure, measure.lo) + " to " + amountText(measure, measure.hi) + " for " + label + ".")
  return exactText(value)
}
