import type { AppField, Comparison } from "../exact/blueprint.ts"
import { amountScale, currencies, currencyKey, fieldParts, isTyped, linkKey, linkLimit, moneyLimit, personBytes, splitAmount } from "../exact/record-fields.ts"
import { recordIntLimit, recordTextBytes } from "../exact/record-model.ts"

type Column = { name: string; type: string }
type Lowered = { known: string[]; test: string[] }
export type Demand = "holds" | "matches"

const quote = (value: string) => JSON.stringify(value)
const text = (bytes: number) => `T.text({ maxBytes: ${bytes} })`
const scalarType = {
  text: text(recordTextBytes),
  int: `T.int({ lo: -${recordIntLimit}, hi: ${recordIntLimit} })`,
  bool: "T.bool()",
  date: "T.date()",
}
const operators = { eq: "===", ne: "!==", gt: ">", ge: ">=", lt: "<", le: "<=" } as const
export const allOf = (parts: readonly string[]) => parts.length ? parts.map(part => `(${part})`).join(" && ") : "true"

function partType(field: AppField, kind: ReturnType<typeof fieldParts>[number]["kind"]) {
  if (kind === "decimal") return `T.decimal({ scale: ${amountScale(field)}, lo: ${quote("-" + moneyLimit)}, hi: ${quote(String(moneyLimit))}, currencySource: { property: ${quote(currencyKey(field))} }, additivity: { kind: "additive" } })`
  if (kind === "currency") return "T.currency()"
  if (kind === "list") return `T.list(${text(recordTextBytes)}, { maxLen: ${linkLimit} })`
  return field.kind === "person" ? text(personBytes) : scalarType[kind]
}

const inputType = (type: string) => type.replace(/, currencySource: \{[^}]*\}, additivity: \{[^}]*\}/, "")
const columns = (field: AppField): Column[] => fieldParts(field).map(({ name, kind, optional }) => ({ name, type: optional ? `T.option(${partType(field, kind)})` : partType(field, kind) }))
const fixedCurrency = (field: AppField) => field.kind === "money" && field.currency ? field.currency : ""

export const inputColumns = (field: AppField): Column[] => columns(field).map(({ name, type }) => ({ name, type: inputType(type) }))

export function propertyColumns(field: AppField): Column[] {
  const currency = fixedCurrency(field), type = `T.enum([${quote(currency)}])`
  return [...columns(field), ...(currency ? [{ name: currencyKey(field), type: field.required ? type : `T.option(${type})` }] : [])]
}

export function columnWrites(field: AppField, linked: boolean, place = (name: string) => "ctx.input." + name): string[] {
  const currency = fixedCurrency(field)
  return [
    ...fieldParts(field).map(({ name }) => `${name}: ${place(name)}`),
    ...(currency ? [`${currencyKey(field)}: ${field.required ? quote(currency) : `E.if(E.isSome(${place(field.key)}), ${quote(currency)}, null)`}`] : []),
    ...(linked && field.kind === "link" ? [`${field.key}: ${place(linkKey(field))}`] : []),
  ]
}

export const recordLinks = (fields: readonly AppField[]) => fields.filter(field => field.kind === "link")
  .map(field => `${field.key}: T.link(${quote(field.target + ".Record")}, ${quote(field.many ? "many" : field.required ? "one" : "optional")})`)

const filled = (value: string) => `E.gt(E.len(E.trim(${value})), 0)`
const paired = (field: AppField) => field.kind === "money" && !field.required

export function heldInvariants(field: AppField): string[] {
  if (paired(field)) return [`pair_${field.key}: row => E.eq(E.isSome(row.${field.key}), E.isSome(row.${currencyKey(field)}))`]
  if (!field.required) return []
  if (field.kind === "text" || field.kind === "person") return [`require_${field.key}: row => ${filled("row." + field.key)}`]
  if (field.kind === "link") return [`require_${field.key}: row => ${field.many ? `E.gt(E.len(row.${linkKey(field)}), 0)` : filled("row." + linkKey(field))}`]
  return []
}

export function missingInputs(field: AppField): string[] {
  if (paired(field)) return field.currency ? [] : [`E.ne(E.isSome(ctx.input.${field.key}), E.isSome(ctx.input.${currencyKey(field)}))`]
  if (!field.required) return []
  if (field.kind === "link" && field.many) return [`E.eq(E.len(ctx.input.${linkKey(field)}), 0)`]
  return ["text", "person", "link"].includes(field.kind) ? [`E.eq(E.len(E.trim(ctx.input.${field.kind === "link" ? linkKey(field) : field.key})), 0)`] : []
}

const known = (field: AppField, source: string) => isTyped(field) && !field.required ? [`E.isSome(${source}.${field.key})`] : []
const amount = (field: AppField, source: string) => field.required ? `${source}.${field.key}` : `E.orElse(${source}.${field.key}, E.dec("0"))`
const currency = (field: AppField, source: string) => field.currency ? quote(field.currency) : field.required ? `${source}.${currencyKey(field)}` : `E.orElse(${source}.${currencyKey(field)}, ${quote(currencies[0]!)})`
export const personOf = (field: AppField, source: string) => field.required ? `${source}.${field.key}` : `E.orElse(${source}.${field.key}, "")`

function lowered(test: Comparison, fields: readonly AppField[], source: string): Lowered {
  const field = fields.find(item => item.key === test.field)!
  const other = test.other ? fields.find(item => item.key === test.value)! : undefined
  if (test.operator === "present") {
    if (field.kind === "text") return { known: [], test: [filled(`${source}.${field.key}`)] }
    if (field.kind === "link" && field.many) return { known: [], test: [`E.gt(E.len(${source}.${linkKey(field)}), 0)`] }
    return { known: [], test: [field.required ? "true" : `E.isSome(${source}.${field.kind === "link" ? linkKey(field) : field.key})`] }
  }
  const operator = operators[test.operator], both = [...known(field, source), ...(other ? known(other, source) : [])]
  if (field.kind === "money") {
    const limit = other ? undefined : splitAmount(test.value)!, against = other ? currency(other, source) : limit!.currency ? quote(limit!.currency) : ""
    const own = currency(field, source)
    return { known: both, test: [
      ...(against && own !== against ? [`${own} === ${against}`] : []),
      `E.${test.operator}(${amount(field, source)}, ${other ? amount(other, source) : `E.dec(${quote(limit!.amount)})`})`,
    ] }
  }
  if (field.kind === "person") return { known: both, test: [`${personOf(field, source)} ${operator} ${other ? personOf(other, source) : quote(test.value)}`] }
  const literal = other ? `${source}.${other.key}` : field.kind === "text" || field.kind === "date" ? quote(test.value) : field.kind === "bool" ? test.value : String(Number(test.value))
  return { known: [], test: [`${source}.${field.key} ${operator} ${literal}`] }
}

export function conditionText(test: Comparison, fields: readonly AppField[], source: string, demand: Demand): string {
  const { known: needed, test: checks } = lowered(test, fields, source)
  if (!needed.length) return checks.length === 1 ? checks[0]! : allOf(checks)
  return demand === "matches" ? allOf([...needed, ...checks]) : `!(${allOf(needed)}) || (${allOf(checks)})`
}
