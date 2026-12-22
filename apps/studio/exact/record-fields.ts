import type { AppField } from "./blueprint.ts"
import { currencyDigits, isCurrency, minorUnits, money } from "./work-items.ts"

export type FieldInput = string | number | boolean | null | string[]
export type FieldPart = { name: string; kind: "text" | "int" | "bool" | "date" | "decimal" | "currency" | "list"; optional: boolean }
export type FieldNames = { locale?: string; person?: (id: string) => string; link?: (target: string, id: string) => string }

export const linkLimit = 63
export const personBytes = 256
export const moneyLimit = 1_000_000_000
export const openScale = 3
export const currencies = ("AED AFN ALL AMD AOA ARS AUD AWG AZN BAM BBD BDT BHD BIF BMD BND BOB BRL BSD BTN BWP BYN BZD CAD CDF CHF CLP CNY COP CRC CUP CVE CZK " +
  "DJF DKK DOP DZD EGP ERN ETB EUR FJD FKP GBP GEL GHS GIP GMD GNF GTQ GYD HKD HNL HTG HUF IDR ILS INR IQD IRR ISK JMD JOD JPY KES KGS KHR KMF KPW KRW KWD KYD KZT " +
  "LAK LBP LKR LRD LSL LYD MAD MDL MGA MKD MMK MNT MOP MRU MUR MVR MWK MXN MYR MZN NAD NGN NIO NOK NPR NZD OMR PAB PEN PGK PHP PKR PLN PYG QAR RON RSD RUB RWF " +
  "SAR SBD SCR SDG SEK SGD SHP SLE SOS SRD SSP STN SYP SZL THB TJS TMT TND TOP TRY TTD TWD TZS UAH UGX USD UYU UZS VES VND VUV WST XAF XCD XCG XOF XPF YER ZAR ZMW ZWG").split(" ")

const plainAmount = (minor: bigint, currency: string) => {
  const digits = currencyDigits(currency), size = (minor < 0n ? -minor : minor).toString().padStart(digits + 1, "0")
  return (minor < 0n ? "-" : "") + size.slice(0, size.length - digits) + (digits ? "." + size.slice(size.length - digits) : "")
}

export const amountInput = (field: AppField, minor: bigint, currency: string) => plainAmount(minor, currency) + (field.currency ? "" : " " + currency)
export const sampleText = (field: AppField): string => ({ text: "Sample", int: "1", bool: "true", date: "2026-01-15", money: field.currency ? "100" : "100 USD",
  person: field.required ? "user:someone" : "", link: field.required ? "LINK-1" : "" })[field.kind]
export function typedSamples(field: AppField, limits: readonly string[]): string[] {
  const blank = field.required ? [] : [""]
  if (field.kind !== "money") return [...new Set([sampleText(field), ...limits, ...(field.kind === "person" ? ["user:someone", "user:another"] : ["LINK-1"]), ...blank])]
  const amounts = limits.flatMap(value => amountOf(field, value) ?? [])
  const near = amounts.flatMap(({ minor, currency }) => [minor, minor - 1n, minor + 1n].map(units => amountInput(field, units, currency)))
  const plain = field.currency ? ["100", "0"] : [...new Set([...amounts.map(({ currency }) => currency), "USD", "EUR"])].flatMap(currency => ["100 " + currency, "0 " + currency])
  return [...new Set([...near, ...plain, ...blank])]
}
export const currencyKey = (field: Pick<AppField, "key">) => field.key + "_currency"
export const linkKey = (field: Pick<AppField, "key" | "many">) => field.key + (field.many ? "_refs" : "_ref")
export const amountScale = (field: Pick<AppField, "currency">) => field.currency ? currencyDigits(field.currency) : openScale
export const isPerson = (value: unknown): value is string => typeof value === "string" && /^user:[^\s\x00-\x1f\x7f]{1,250}$/.test(value)
const isReference = (value: string) => /^[A-Za-z0-9][A-Za-z0-9_.:-]{0,119}$/.test(value)
export const isTyped = (field: AppField) => field.kind === "money" || field.kind === "person" || field.kind === "link"

export function fieldParts(field: AppField): FieldPart[] {
  const optional = !field.required
  if (field.kind === "money") return [{ name: field.key, kind: "decimal", optional }, ...(field.currency ? [] : [{ name: currencyKey(field), kind: "currency" as const, optional }])]
  if (field.kind === "link") return [field.many ? { name: linkKey(field), kind: "list", optional: false } : { name: linkKey(field), kind: "text", optional }]
  return [{ name: field.key, kind: field.kind === "person" ? "text" : field.kind, optional: field.kind === "person" && optional }]
}

export const storedKeys = (field: AppField) => [...new Set([...fieldParts(field).map(part => part.name), ...(field.kind === "money" ? [currencyKey(field)] : [])])]

export function splitAmount(value: unknown): { amount: string; currency: string } | undefined {
  const match = typeof value === "string" ? /^(-?(?:0|[1-9]\d*)(?:\.\d+)?)(?: ([A-Z]{3}))?$/.exec(value) : null
  return match ? { amount: match[1]!, currency: match[2] ?? "" } : undefined
}

export function amountOf(field: AppField, value: unknown): { minor: bigint; currency: string } | undefined {
  const parts = splitAmount(value), currency = field.currency || parts?.currency
  if (!parts || !currency || (field.currency && parts.currency && parts.currency !== field.currency)) return undefined
  const minor = minorUnits(parts.amount, currency)
  return minor === undefined ? undefined : { minor, currency }
}

export function storedValue(field: AppField, values: Record<string, unknown>): unknown {
  if (field.kind === "money") {
    const saved = values[field.key], amount = typeof saved === "number" ? String(saved) : saved, currency = field.currency || values[currencyKey(field)]
    if (typeof amount !== "string" || !isCurrency(currency)) return ""
    return field.currency ? amount : amount + " " + currency
  }
  if (field.kind === "person") return typeof values[field.key] === "string" ? values[field.key] : ""
  if (field.kind === "link") {
    const value = values[linkKey(field)]
    return field.many ? (Array.isArray(value) ? value.filter(item => typeof item === "string").join(",") : "") : typeof value === "string" ? value : ""
  }
  return values[field.key]
}

export function amountEntry(field: AppField, value: unknown): { amount: string; currency: string } {
  const amount = amountOf(field, value)
  return amount ? { amount: plainAmount(amount.minor, amount.currency), currency: amount.currency } : { amount: "", currency: "" }
}

export function fieldGap(field: AppField, text: string): string {
  if (!text.trim()) return field.required ? (field.kind === "money" ? "Enter an amount for " : "Choose a value for ") + field.label : ""
  if (field.kind === "money") {
    const parts = splitAmount(text), currency = field.currency || parts?.currency
    if (!parts) return "Enter an amount for " + field.label
    if (!currency) return "Choose a currency for " + field.label
    if (parts.currency && parts.currency !== currency) return field.label + " is always in " + currency
    if (!field.currency && !currencies.includes(currency)) return "Choose a currency for " + field.label
    const minor = minorUnits(parts.amount, currency), digits = currencyDigits(currency)
    if (minor === undefined) return digits ? "Use at most " + digits + " decimal places for " + field.label : "Enter a whole amount for " + field.label
    return (minor < 0n ? -minor : minor) > BigInt(moneyLimit) * 10n ** BigInt(digits) ? "Use a smaller amount for " + field.label : ""
  }
  if (field.kind === "person") return isPerson(text) ? "" : "Choose a person for " + field.label
  const ids = field.many ? text.split(",") : [text]
  if (ids.length > linkLimit) return "Choose at most " + linkLimit + " records for " + field.label
  return ids.every(isReference) && new Set(ids).size === ids.length ? "" : "Choose a record for " + field.label
}

export function fieldEntry(field: AppField, text: string): Record<string, FieldInput> {
  const gap = fieldGap(field, text)
  if (gap) throw Error(gap)
  const value = text.trim()
  if (field.kind === "link") return { [linkKey(field)]: field.many ? (value ? value.split(",") : []) : value || null }
  if (field.kind === "person") return { [field.key]: value || null }
  const parts = splitAmount(value)
  return { [field.key]: parts?.amount ?? null, ...(field.currency ? {} : { [currencyKey(field)]: parts?.currency ?? null }) }
}

export function typedText(field: AppField, value: unknown, names: FieldNames = {}): string {
  if (typeof value !== "string" || !value) return ""
  if (field.kind === "money") {
    const amount = amountOf(field, value)
    return amount ? money(amount.minor, amount.currency) : ""
  }
  if (field.kind === "person") return names.person?.(value) || value.replace(/^user:/, "")
  return value.split(",").map(id => names.link?.(field.target ?? "", id) || id).join(", ")
}

export function sameStored(field: AppField, left: Record<string, unknown>, right: Record<string, unknown>): boolean {
  const before = storedValue(field, left), after = storedValue(field, right)
  const amount = amountOf(field, before), next = amountOf(field, after)
  return amount && next ? amount.minor === next.minor && amount.currency === next.currency : (before ?? "") === (after ?? "")
}

export function fieldChange(before: AppField, after: AppField): string {
  if (before.kind !== after.kind) return "type"
  if (before.kind === "money" && (before.currency ?? "") !== (after.currency ?? "")) return "currency"
  if (before.kind === "link" && before.target !== after.target) return "linked record type"
  return before.kind === "link" && !!before.many !== !!after.many ? "number of linked records" : ""
}
