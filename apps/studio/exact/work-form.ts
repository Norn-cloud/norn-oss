import { currencyDigits, isCurrency, type WorkFieldKind, type WorkFieldOption, type WorkFormField } from "./work-items.ts"

type Bound = number | string

export type IrType =
  | { kind: "bool" }
  | { kind: "int"; lo?: Bound; hi?: Bound }
  | { kind: "decimal"; scale: number; lo?: string; hi?: string }
  | { kind: "quantity"; amount: { scale: number; lo?: string; hi?: string }; unit: { system: string; code: string } }
  | { kind: "currency" }
  | { kind: "text"; maxBytes?: number }
  | { kind: "enum"; values: string[] }
  | { kind: "instant" }
  | { kind: "date" }
  | { kind: "duration" }
  | { kind: "option"; inner: IrType }
  | { kind: "list"; elem: IrType; maxLen?: number }
  | { kind: "record"; members: Record<string, IrType> }
  | { kind: "json-ext" }

export type JsonValue = null | boolean | number | string | JsonValue[] | { [key: string]: JsonValue }

export type FormSpec = { key: string; type: IrType; label?: string; options?: readonly WorkFieldOption[]; currency?: string; read?: (raw: string, label: string) => JsonValue }

export type FieldOptions = { label: string; value?: string; hint?: string; code?: string; unit?: string; choices?: WorkFieldOption[] }

export type FieldProblem = { code: "enter" | "choose" | "shorten" | "keep"; field: string; rule: string; low: string; high: string; row: string; cell: string }

const verbs = { enter: "Enter", choose: "Choose", shorten: "Shorten", keep: "Keep" } as const
const rules: Record<string, (low: string, high: string) => string> = {
  "": () => "",
  number: () => " as a number",
  whole: () => " as a whole number",
  decimals: low => " with at most " + low + " decimal place" + (low === "1" ? "" : "s"),
  between: (low, high) => " between " + low + " and " + high,
  min: low => " of at least " + low,
  max: low => " of at most " + low,
  instant: () => " as a date and time",
  duration: () => " as a duration, for example 1h 30m",
  currency: () => " as a three-letter currency code",
  date: () => " as a date",
  json: () => " as valid JSON",
  list: () => " as a JSON list",
  object: () => " as a JSON object",
  only: low => " with only " + low,
  null: () => " (use null when empty)",
  source: () => ". It comes from the source system and can’t be typed here",
  bytes: low => " to fit " + low + " bytes",
  items: low => " to at most " + low + " item" + (low === "1" ? "" : "s"),
}

export class FieldError extends Error {
  readonly problem: FieldProblem
  constructor(problem: FieldProblem) {
    super(problem.rule === "reference" ? "Enter a reference using letters, numbers, dots, dashes or underscores"
      : verbs[problem.code] + " " + problem.field + rules[problem.rule]!(problem.low, problem.high))
    this.problem = problem
  }
}

export const fieldError = (code: FieldProblem["code"], field: string, rule = "", low = "", high = "") =>
  new FieldError({ code, field, rule, low, high, row: "", cell: "" })

export function workedOut<T>(read: () => T): T {
  try { return read() }
  catch (error) { throw error instanceof FieldError ? new FieldError({ ...error.problem, code: "keep" }) : error }
}

const maxScale = 28
const maxMantissa = 79228162514264337593543950335n

export function humanize(value: string) {
  const words = value.replace(/([a-z0-9])([A-Z])/g, "$1 $2").split(/[\s_\-.]+/).filter(Boolean)
    .map(word => /^[A-Z0-9]{2,}$/.test(word) ? word : word.toLowerCase())
  const text = words.join(" ")
  return text ? text[0]!.toUpperCase() + text.slice(1) : value
}

function plain(type: IrType): IrType {
  return type.kind === "option" ? plain(type.inner) : type
}

function fieldKind(type: IrType): WorkFieldKind {
  const inner = plain(type)
  return inner.kind === "list" || inner.kind === "record" || inner.kind === "json-ext" || inner.kind === "option" ? "json" : inner.kind
}

function defaultHint(type: IrType): { code: string; detail: string } {
  if (type.kind === "list") return { code: "list", detail: type.maxLen === undefined ? "" : String(type.maxLen) }
  if (type.kind === "record") return { code: "record", detail: Object.keys(type.members).join(", ") }
  if (type.kind === "json-ext") return { code: "json", detail: "" }
  return { code: type.kind === "duration" || type.kind === "instant" ? type.kind : "", detail: "" }
}

export function formField(key: string, type: IrType, options: FieldOptions): WorkFormField {
  const inner = plain(type)
  const kind = fieldKind(type)
  const unit = options.unit ?? (inner.kind === "quantity" ? inner.unit.code : "")
  const { code, detail } = options.code ? { code: options.code, detail: "" } : defaultHint(inner)
  const choices = inner.kind === "enum" ? options.choices ?? inner.values.map(id => ({ id, label: humanize(id) })) : options.choices
  return {
    key, label: options.label, kind, required: type.kind !== "option", value: options.value ?? "",
    ...(unit ? { unit } : {}), ...(options.hint ? { hint: options.hint } : {}), ...(code ? { code } : {}), ...(detail ? { detail } : {}),
    ...(choices ? { options: choices } : {}),
  }
}

export function referenceField(key: string, label: string, candidates: readonly WorkFieldOption[], value = ""): WorkFormField {
  return { key, label, kind: "reference", required: true, value, options: [...candidates] }
}

const enter = (label: string, rule = "", low = "", high = "") => fieldError("enter", label, rule, low, high)
const choose = (label: string) => fieldError("choose", label)

const grouped = (digits: string) => digits.replace(/\B(?=(\d{3})+(?!\d))/g, ",")

export function numeral(raw: string) {
  const text = raw.normalize("NFKC")
    .replace(/[\u0660-\u0669]/g, d => String(d.charCodeAt(0) - 0x0660))
    .replace(/[\u06f0-\u06f9]/g, d => String(d.charCodeAt(0) - 0x06f0))
    .replace(/\u066b/g, ".").replace(/\u066c/g, ",").replace(/\u2212/g, "-").replace(/\s/g, "")
  return /^-?\d{1,3}(?:,\d{3})+(?:\.\d+)?$/.test(text) ? text.replace(/,/g, "") : text
}

export function mantissa(text: string, scale: number): bigint | undefined {
  const parts = /^(-?)(\d+)(?:\.(\d+))?$/.exec(text)
  if (!parts) return undefined
  const [, sign, whole = "0", fraction = ""] = parts
  if (fraction.length > scale && /[1-9]/.test(fraction.slice(scale))) return undefined
  const size = BigInt(whole) * 10n ** BigInt(scale) + BigInt(fraction.slice(0, scale).padEnd(scale, "0") || "0")
  return sign ? -size : size
}

export function scaled(value: bigint, scale: number) {
  const size = value < 0n ? -value : value
  const digits = size.toString().padStart(scale + 1, "0")
  const whole = digits.slice(0, digits.length - scale), fraction = digits.slice(digits.length - scale)
  return (value < 0n ? "-" : "") + whole + (scale ? "." + fraction : "")
}

function shown(value: bigint, scale: number) {
  const text = scaled(value, scale)
  const [whole = "", fraction] = text.replace(/^-/, "").split(".")
  const trimmed = fraction?.replace(/0+$/, "")
  return (text.startsWith("-") ? "-" : "") + grouped(whole) + (trimmed ? "." + trimmed : "")
}

export const shortest = (value: string) => shown(mantissa(value, value.split(".")[1]?.length ?? 0) ?? 0n, value.split(".")[1]?.length ?? 0)

function decimal(raw: string, amount: { scale: number; lo?: string; hi?: string }, label: string, unit = "") {
  const scale = amount.scale
  if (!Number.isInteger(scale) || scale < 0 || scale > maxScale) throw enter(label)
  const text = numeral(raw)
  if (!/^-?\d+(?:\.\d+)?$/.test(text)) throw enter(label, "number")
  const value = mantissa(text, scale)
  if (value === undefined) throw scale ? enter(label, "decimals", String(scale)) : enter(label, "whole")
  const lo = amount.lo === undefined ? -maxMantissa : mantissa(amount.lo, scale) ?? -maxMantissa
  const hi = amount.hi === undefined ? maxMantissa : mantissa(amount.hi, scale) ?? maxMantissa
  if (value < lo || value > hi) {
    const suffix = unit ? " " + unit : ""
    throw amount.lo !== undefined && amount.hi !== undefined ? enter(label, "between", shown(lo, scale), shown(hi, scale) + suffix)
      : value < lo ? enter(label, "min", shown(lo, scale) + suffix) : enter(label, "max", shown(hi, scale) + suffix)
  }
  return scaled(value, scale)
}

function integer(raw: string, type: { lo?: Bound; hi?: Bound }, label: string) {
  const text = numeral(raw)
  if (!/^-?\d+$/.test(text)) throw enter(label, "whole")
  const value = BigInt(text)
  const lo = type.lo === undefined ? BigInt(Number.MIN_SAFE_INTEGER) : BigInt(type.lo)
  const hi = type.hi === undefined ? BigInt(Number.MAX_SAFE_INTEGER) : BigInt(type.hi)
  if (value < lo || value > hi || value < BigInt(Number.MIN_SAFE_INTEGER) || value > BigInt(Number.MAX_SAFE_INTEGER))
    throw type.lo !== undefined && type.hi !== undefined ? enter(label, "between", grouped(String(lo)), grouped(String(hi)))
      : value < lo ? enter(label, "min", grouped(String(lo))) : enter(label, "max", grouped(String(hi)))
  return Number(value)
}

export function majorUnits(minor: unknown, currency: string) {
  if (!isCurrency(currency) || !/^-?\d+$/.test(String(minor))) return ""
  return scaled(BigInt(String(minor)), currencyDigits(currency))
}

function minorAmount(raw: string, type: { lo?: Bound; hi?: Bound }, label: string, currency: string) {
  const scale = currencyDigits(currency)
  const bound = (value: Bound | undefined) => value === undefined ? undefined : scaled(BigInt(value), scale)
  const lo = bound(type.lo), hi = bound(type.hi)
  const minor = Number(mantissa(decimal(raw, { scale, ...lo === undefined ? {} : { lo }, ...hi === undefined ? {} : { hi } }, label, currency), scale))
  if (!Number.isSafeInteger(minor)) throw enter(label, "number")
  return minor
}

export function readDay(raw: string) {
  const text = numeral(raw.trim().replace(/\s*([/.\-])\s*/g, "$1").replace(/\s+/g, "/"))
  if (civil(text)) return text
  const parts = /^(\d{1,2})[/.\-](\d{1,2})[/.\-](\d{4})$/.exec(text) ?? /^(\d{2})(\d{2})(\d{4})$/.exec(text)
  const day = parts ? parts[3] + "-" + parts[2]!.padStart(2, "0") + "-" + parts[1]!.padStart(2, "0") : ""
  return civil(day) ? day : ""
}

export function readMoment(raw: string) {
  const parts = /^(.+?)[\sTt,،]+(\d{1,2}):(\d{2})$/.exec(raw.normalize("NFKC").trim().replace(/[\u0660-\u0669]/g, d => String(d.charCodeAt(0) - 0x0660)))
  const day = parts ? readDay(parts[1]!) : ""
  return day && Number(parts![2]) < 24 && Number(parts![3]) < 60 ? day + "T" + parts![2]!.padStart(2, "0") + ":" + parts![3] : ""
}

function civil(text: string) {
  const parts = /^(\d{4})-(\d{2})-(\d{2})$/.exec(text)
  if (!parts) return false
  const [year, month, day] = parts.slice(1).map(Number) as [number, number, number]
  const date = new Date(Date.UTC(year, month - 1, day))
  return year >= 1 && date.getUTCFullYear() === year && date.getUTCMonth() === month - 1 && date.getUTCDate() === day
}

function zoneOffset(epoch: number, timeZone: string) {
  const fields = new Intl.DateTimeFormat("en-US", {
    timeZone, hourCycle: "h23", year: "numeric", month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", second: "2-digit",
  }).formatToParts(new Date(epoch))
  const at = (type: string) => Number(fields.find(item => item.type === type)?.value)
  return Date.UTC(at("year"), at("month") - 1, at("day"), at("hour"), at("minute"), at("second")) - Math.floor(epoch / 1000) * 1000
}

function instant(raw: string, label: string, timeZone: string) {
  const text = readMoment(raw) || raw.trim()
  const parts = /^(\d{4}-\d{2}-\d{2})[Tt ](\d{2}):(\d{2})(?::(\d{2})(\.\d{1,9})?)?(Z|z|[+-]\d{2}:\d{2})?$/.exec(text)
  if (!parts || !civil(parts[1]!)) throw enter(label, "instant")
  const [, day, hour, minute, second = "00", fraction = "", zone] = parts
  if (Number(hour) > 23 || Number(minute) > 59 || Number(second) > 59) throw enter(label, "instant")
  if (zone) {
    if (zone !== "Z" && zone !== "z" && (Number(zone.slice(1, 3)) > 23 || Number(zone.slice(4)) > 59))
      throw enter(label, "instant")
    return day + "T" + hour + ":" + minute + ":" + second + fraction + (zone === "z" ? "Z" : zone)
  }
  const [year, month, date] = day!.split("-").map(Number) as [number, number, number]
  const wall = Date.UTC(year, month - 1, date, Number(hour), Number(minute), Number(second))
  let epoch = wall
  try {
    for (let pass = 0; pass < 2; pass++) epoch = wall - zoneOffset(epoch, timeZone)
  } catch { throw enter(label, "instant") }
  if (!Number.isFinite(epoch)) throw enter(label, "instant")
  return new Date(epoch).toISOString().slice(0, 19) + fraction + "Z"
}

function duration(raw: string, label: string) {
  const text = raw.trim().replace(/\s+/g, " ")
  const fail = () => enter(label, "duration")
  const sign = text.startsWith("-") ? "-" : ""
  const body = text.replace(/^[+-]/, "").trim()
  let hours = 0n, minutes = 0n, seconds = 0n, fraction = ""
  const iso = /^PT(?:(\d+)H)?(?:(\d+)M)?(?:(\d+)(?:\.(\d{1,9}))?S)?$/i.exec(body)
  const words = /^(?:(\d+)\s*d(?:ays?)?\s*)?(?:(\d+)\s*h(?:(?:ou)?rs?)?\s*)?(?:(\d+)\s*m(?:in(?:ute)?s?)?\s*)?(?:(\d+)(?:\.(\d{1,9}))?\s*s(?:ec(?:ond)?s?)?)?$/i.exec(body)
  const clock = /^(\d+):([0-5]\d)(?::([0-5]\d))?$/.exec(body)
  if (iso && body.length > 2) {
    hours = BigInt(iso[1] ?? 0); minutes = BigInt(iso[2] ?? 0); seconds = BigInt(iso[3] ?? 0); fraction = iso[4] ?? ""
  } else if (words && body !== "") {
    hours = BigInt(words[1] ?? 0) * 24n + BigInt(words[2] ?? 0); minutes = BigInt(words[3] ?? 0)
    seconds = BigInt(words[4] ?? 0); fraction = words[5] ?? ""
  } else if (clock) {
    hours = BigInt(clock[1]!); minutes = BigInt(clock[2]!); seconds = BigInt(clock[3] ?? 0)
  } else throw fail()
  const total = ((hours * 60n + minutes) * 60n + seconds) * 1_000_000_000n + BigInt(fraction.padEnd(9, "0") || "0")
  if (total > 170141183460469231731687303715884105727n) throw fail()
  const h = total / 3_600_000_000_000n, m = total / 60_000_000_000n % 60n, s = total / 1_000_000_000n % 60n
  const nanos = (total % 1_000_000_000n).toString().padStart(9, "0").replace(/0+$/, "")
  const secondsPart = s || nanos || (!h && !m) ? s + (nanos ? "." + nanos : "") + "S" : ""
  return sign + "PT" + (h ? h + "H" : "") + (m ? m + "M" : "") + secondsPart
}

function encodedBytes(text: string) {
  return new TextEncoder().encode(text).length
}

function scalar(type: IrType, raw: string, label: string, timeZone: string): JsonValue {
  switch (type.kind) {
    case "bool":
      if (raw === "true" || raw === "false") return raw === "true"
      throw choose(label)
    case "int": return integer(raw, type, label)
    case "decimal": return decimal(raw, type, label)
    case "quantity": return decimal(raw, type.amount, label, type.unit.code)
    case "currency": {
      const code = raw.trim().toUpperCase()
      if (!/^[A-Z]{3}$/.test(code)) throw enter(label, "currency")
      return code
    }
    case "text": {
      const text = raw.trim()
      if (type.maxBytes !== undefined && encodedBytes(text) > type.maxBytes)
        throw fieldError("shorten", label, "bytes", String(type.maxBytes))
      return text
    }
    case "enum":
      if (type.values.includes(raw)) return raw
      throw choose(label)
    case "date": {
      const day = readDay(raw)
      if (!day) throw enter(label, "date")
      return day
    }
    case "instant": return instant(raw, label, timeZone)
    case "duration": return duration(raw, label)
    case "option": return raw.trim() === "" ? null : scalar(type.inner, raw, label, timeZone)
    case "list": case "record": case "json-ext": {
      let parsed: unknown
      try { parsed = JSON.parse(raw) } catch { throw enter(label, "json") }
      return structured(type, parsed, label, timeZone)
    }
  }
}

export const readValue = (type: IrType, raw: string, label: string) => scalar(type, raw, label, "UTC")

function structured(type: IrType, value: unknown, label: string, timeZone: string): JsonValue {
  switch (type.kind) {
    case "option": return value === null || value === undefined ? null : structured(type.inner, value, label, timeZone)
    case "list": {
      if (!Array.isArray(value)) throw enter(label, "list")
      if (type.maxLen !== undefined && value.length > type.maxLen)
        throw fieldError("shorten", label, "items", String(type.maxLen))
      return value.map((item, index) => structured(type.elem, item, label + " #" + (index + 1), timeZone))
    }
    case "record": {
      if (!value || typeof value !== "object" || Array.isArray(value)) throw enter(label, "object")
      const fields = value as Record<string, unknown>
      const extra = Object.keys(fields).find(name => !Object.hasOwn(type.members, name))
      if (extra !== undefined) throw enter(label, "only", Object.keys(type.members).join(", "))
      return Object.fromEntries(Object.entries(type.members).map(([name, member]) => {
        if (!Object.hasOwn(fields, name)) {
          if (member.kind === "option") throw enter(label + " " + name, "null")
          throw enter(label + " " + name)
        }
        return [name, structured(member, fields[name], label + " " + name, timeZone)]
      }))
    }
    case "json-ext": return json(value, label)
    case "bool":
      if (typeof value === "boolean") return value
      throw choose(label)
    case "int":
      if (typeof value === "number" && Number.isInteger(value)) return integer(String(value), type, label)
      if (typeof value === "string") return integer(value, type, label)
      throw enter(label, "whole")
    case "decimal": case "quantity":
      if (typeof value === "number" && Number.isFinite(value) && !/e/i.test(String(value)))
        return scalar(type, String(value), label, timeZone)
      if (typeof value === "string") return scalar(type, value, label, timeZone)
      throw enter(label, "number")
    default:
      if (typeof value !== "string") throw type.kind === "enum" ? choose(label) : enter(label)
      return scalar(type, value, label, timeZone)
  }
}

function json(value: unknown, label: string): JsonValue {
  if (value === null || typeof value === "boolean" || typeof value === "string") return value
  if (typeof value === "number" && Number.isFinite(value)) return value
  if (Array.isArray(value)) return value.map(item => json(item, label))
  if (value && typeof value === "object")
    return Object.fromEntries(Object.entries(value).map(([name, item]) => [name, json(item, label)]))
  throw enter(label, "json")
}

export function formInput(spec: readonly FormSpec[], answers: Readonly<Record<string, string>>,
  settings: { timeZone?: string } = {}): Record<string, JsonValue> {
  const timeZone = settings.timeZone ?? "UTC"
  const input: Record<string, JsonValue> = {}
  for (const { key, type, label: given, options, currency, read } of spec) {
    const label = given ?? humanize(key)
    const raw = Object.hasOwn(answers, key) ? answers[key]! : ""
    if (raw.trim() === "") {
      if (type.kind === "option") { input[key] = null; continue }
      throw type.kind === "bool" || type.kind === "enum" || options ? choose(label) : enter(label)
    }
    if (read) {
      try { input[key] = read(raw, label) }
      catch (error) { throw error instanceof FieldError && error.problem.cell ? new FieldError({ ...error.problem, cell: `${key}-${error.problem.cell}` }) : error }
      continue
    }
    if (options && !options.some(option => option.id === raw)) throw choose(label)
    const whole = currency === undefined ? undefined : plain(type)
    input[key] = whole?.kind === "int" ? minorAmount(raw, whole, label, currency!) : scalar(type, raw, label, timeZone)
  }
  return input
}

export function inputSpec(schema: Readonly<Record<string, IrType>> | null | undefined, labels: Readonly<Record<string, string>> = {}): FormSpec[] {
  return Object.entries(schema ?? {}).map(([key, type]) => ({ key, type, label: labels[key] ?? humanize(key) }))
}

export function formFields(spec: readonly FormSpec[], values: Readonly<Record<string, string>> = {}): WorkFormField[] {
  return spec.map(({ key, type, label, options }) => options
    ? { ...referenceField(key, label ?? humanize(key), options, values[key] ?? ""), required: type.kind !== "option" }
    : formField(key, type, { label: label ?? humanize(key), value: values[key] ?? "" }))
}

const dayKey = (day: Date) => [String(day.getFullYear()).padStart(4, "0"), ...[day.getMonth() + 1, day.getDate()].map(part => String(part).padStart(2, "0"))].join("-")

export function dayEntry(now = new Date()) {
  return { today: dayKey(now), yesterday: dayKey(new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1)) }
}
