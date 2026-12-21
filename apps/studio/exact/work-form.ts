import type { WorkFieldKind, WorkFieldOption, WorkFormField } from "./work-items.ts"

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

export type FormSpec = { key: string; type: IrType; label?: string; options?: readonly WorkFieldOption[] }

export type FieldOptions = { label: string; value?: string; hint?: string; unit?: string; choices?: WorkFieldOption[] }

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

function defaultHint(type: IrType) {
  if (type.kind === "duration") return "Hours, minutes and seconds, for example 1h 30m"
  if (type.kind === "instant") return "Date and time in UTC"
  if (type.kind === "list") return "A JSON list" + (type.maxLen === undefined ? "" : " of up to " + type.maxLen + " items")
  if (type.kind === "record") return "A JSON object with " + Object.keys(type.members).join(", ")
  if (type.kind === "json-ext") return "JSON"
  return ""
}

export function formField(key: string, type: IrType, options: FieldOptions): WorkFormField {
  const inner = plain(type)
  const kind = fieldKind(type)
  const unit = options.unit ?? (inner.kind === "quantity" ? inner.unit.code : "")
  const hint = options.hint ?? defaultHint(inner)
  const choices = inner.kind === "enum" ? options.choices ?? inner.values.map(id => ({ id, label: humanize(id) })) : options.choices
  return {
    key, label: options.label, kind, required: type.kind !== "option", value: options.value ?? "",
    ...(unit ? { unit } : {}), ...(hint ? { hint } : {}), ...(choices ? { options: choices } : {}),
  }
}

export function referenceField(key: string, label: string, candidates: readonly WorkFieldOption[], value = ""): WorkFormField {
  return { key, label, kind: "reference", required: true, value, options: [...candidates] }
}

const enter = (label: string, detail = "") => Error("Enter " + label + detail)
const choose = (label: string) => Error("Choose " + label)
const shorten = (label: string, detail: string) => Error("Shorten " + label + detail)

const grouped = (digits: string) => digits.replace(/\B(?=(\d{3})+(?!\d))/g, ",")

function numeral(raw: string) {
  const text = raw.normalize("NFKC")
    .replace(/[\u0660-\u0669]/g, d => String(d.charCodeAt(0) - 0x0660))
    .replace(/[\u06f0-\u06f9]/g, d => String(d.charCodeAt(0) - 0x06f0))
    .replace(/\u066b/g, ".").replace(/\u066c/g, ",").replace(/\u2212/g, "-").replace(/\s/g, "")
  return /^-?\d{1,3}(?:,\d{3})+(?:\.\d+)?$/.test(text) ? text.replace(/,/g, "") : text
}

function mantissa(text: string, scale: number): bigint | undefined {
  const parts = /^(-?)(\d+)(?:\.(\d+))?$/.exec(text)
  if (!parts) return undefined
  const [, sign, whole = "0", fraction = ""] = parts
  if (fraction.length > scale && /[1-9]/.test(fraction.slice(scale))) return undefined
  const size = BigInt(whole) * 10n ** BigInt(scale) + BigInt(fraction.slice(0, scale).padEnd(scale, "0") || "0")
  return sign ? -size : size
}

function scaled(value: bigint, scale: number) {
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

function decimal(raw: string, amount: { scale: number; lo?: string; hi?: string }, label: string, unit = "") {
  const scale = amount.scale
  if (!Number.isInteger(scale) || scale < 0 || scale > maxScale) throw enter(label)
  const text = numeral(raw)
  if (!/^-?\d+(?:\.\d+)?$/.test(text)) throw enter(label, " as a number")
  const value = mantissa(text, scale)
  if (value === undefined)
    throw enter(label, scale ? " with at most " + scale + " decimal place" + (scale === 1 ? "" : "s") : " as a whole number")
  const lo = amount.lo === undefined ? -maxMantissa : mantissa(amount.lo, scale) ?? -maxMantissa
  const hi = amount.hi === undefined ? maxMantissa : mantissa(amount.hi, scale) ?? maxMantissa
  if (value < lo || value > hi) {
    const suffix = unit ? " " + unit : ""
    throw enter(label, amount.lo !== undefined && amount.hi !== undefined
      ? " between " + shown(lo, scale) + " and " + shown(hi, scale) + suffix
      : value < lo ? " of at least " + shown(lo, scale) + suffix : " of at most " + shown(hi, scale) + suffix)
  }
  return scaled(value, scale)
}

function integer(raw: string, type: { lo?: Bound; hi?: Bound }, label: string) {
  const text = numeral(raw)
  if (!/^-?\d+$/.test(text)) throw enter(label, " as a whole number")
  const value = BigInt(text)
  const lo = type.lo === undefined ? BigInt(Number.MIN_SAFE_INTEGER) : BigInt(type.lo)
  const hi = type.hi === undefined ? BigInt(Number.MAX_SAFE_INTEGER) : BigInt(type.hi)
  if (value < lo || value > hi || value < BigInt(Number.MIN_SAFE_INTEGER) || value > BigInt(Number.MAX_SAFE_INTEGER))
    throw enter(label, type.lo !== undefined && type.hi !== undefined
      ? " between " + grouped(String(lo)) + " and " + grouped(String(hi))
      : value < lo ? " of at least " + grouped(String(lo)) : " of at most " + grouped(String(hi)))
  return Number(value)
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
  const text = raw.trim()
  const parts = /^(\d{4}-\d{2}-\d{2})[Tt ](\d{2}):(\d{2})(?::(\d{2})(\.\d{1,9})?)?(Z|z|[+-]\d{2}:\d{2})?$/.exec(text)
  if (!parts || !civil(parts[1]!)) throw enter(label, " as a date and time")
  const [, day, hour, minute, second = "00", fraction = "", zone] = parts
  if (Number(hour) > 23 || Number(minute) > 59 || Number(second) > 59) throw enter(label, " as a date and time")
  if (zone) {
    if (zone !== "Z" && zone !== "z" && (Number(zone.slice(1, 3)) > 23 || Number(zone.slice(4)) > 59))
      throw enter(label, " as a date and time")
    return day + "T" + hour + ":" + minute + ":" + second + fraction + (zone === "z" ? "Z" : zone)
  }
  const [year, month, date] = day!.split("-").map(Number) as [number, number, number]
  const wall = Date.UTC(year, month - 1, date, Number(hour), Number(minute), Number(second))
  let epoch = wall
  try {
    for (let pass = 0; pass < 2; pass++) epoch = wall - zoneOffset(epoch, timeZone)
  } catch { throw enter(label, " as a date and time") }
  if (!Number.isFinite(epoch)) throw enter(label, " as a date and time")
  return new Date(epoch).toISOString().slice(0, 19) + fraction + "Z"
}

function duration(raw: string, label: string) {
  const text = raw.trim().replace(/\s+/g, " ")
  const fail = () => enter(label, " as a duration, for example 1h 30m")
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
      if (!/^[A-Z]{3}$/.test(code)) throw enter(label, " as a three-letter currency code")
      return code
    }
    case "text": {
      const text = raw.trim()
      if (type.maxBytes !== undefined && encodedBytes(text) > type.maxBytes)
        throw shorten(label, " to fit " + type.maxBytes + " bytes")
      return text
    }
    case "enum":
      if (type.values.includes(raw)) return raw
      throw choose(label)
    case "date": {
      const text = numeral(raw)
      if (!civil(text)) throw enter(label, " as a date")
      return text
    }
    case "instant": return instant(raw, label, timeZone)
    case "duration": return duration(raw, label)
    case "option": return raw.trim() === "" ? null : scalar(type.inner, raw, label, timeZone)
    case "list": case "record": case "json-ext": {
      let parsed: unknown
      try { parsed = JSON.parse(raw) } catch { throw enter(label, " as valid JSON") }
      return structured(type, parsed, label, timeZone)
    }
  }
}

function structured(type: IrType, value: unknown, label: string, timeZone: string): JsonValue {
  switch (type.kind) {
    case "option": return value === null || value === undefined ? null : structured(type.inner, value, label, timeZone)
    case "list": {
      if (!Array.isArray(value)) throw enter(label, " as a JSON list")
      if (type.maxLen !== undefined && value.length > type.maxLen)
        throw shorten(label, " to at most " + type.maxLen + " item" + (type.maxLen === 1 ? "" : "s"))
      return value.map((item, index) => structured(type.elem, item, label + " item " + (index + 1), timeZone))
    }
    case "record": {
      if (!value || typeof value !== "object" || Array.isArray(value)) throw enter(label, " as a JSON object")
      const fields = value as Record<string, unknown>
      const extra = Object.keys(fields).find(name => !Object.hasOwn(type.members, name))
      if (extra !== undefined) throw enter(label, " with only " + Object.keys(type.members).join(", "))
      return Object.fromEntries(Object.entries(type.members).map(([name, member]) => {
        if (!Object.hasOwn(fields, name)) {
          if (member.kind === "option") throw enter(label + " " + name, " (use null when empty)")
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
      throw enter(label, " as a whole number")
    case "decimal": case "quantity":
      if (typeof value === "number" && Number.isFinite(value) && !/e/i.test(String(value)))
        return scalar(type, String(value), label, timeZone)
      if (typeof value === "string") return scalar(type, value, label, timeZone)
      throw enter(label, " as a number")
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
  throw enter(label, " as valid JSON")
}

export function formInput(spec: readonly FormSpec[], answers: Readonly<Record<string, string>>,
  settings: { timeZone?: string } = {}): Record<string, JsonValue> {
  const timeZone = settings.timeZone ?? "UTC"
  const input: Record<string, JsonValue> = {}
  for (const { key, type, label: given, options } of spec) {
    const label = given ?? humanize(key)
    const raw = Object.hasOwn(answers, key) ? answers[key]! : ""
    if (raw.trim() === "") {
      if (type.kind === "option") { input[key] = null; continue }
      throw type.kind === "bool" || type.kind === "enum" || options ? choose(label) : enter(label)
    }
    if (options && !options.some(option => option.id === raw)) throw choose(label)
    input[key] = scalar(type, raw, label, timeZone)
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
