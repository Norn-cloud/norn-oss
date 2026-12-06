const capital = (text: string): string => text.charAt(0).toUpperCase() + text.slice(1)

export const spaced = (name: string): string => name.replaceAll("_", " ")

export const sentence = (text: string): string => capital(text)

export const plural = (count: number, one: string, many = `${one}s`): string => `${count.toLocaleString("en")} ${count === 1 ? one : many}`

export const pathWords = (name: string): string | undefined => {
  const body = /^norn_path_(.+)_value$/.exec(name)?.[1]
  if (body === undefined) return undefined
  const parts: string[] = []
  let at = 0
  while (at < body.length) {
    const length = /^(\d+)_/.exec(body.slice(at))
    if (length === null) return undefined
    const size = Number(length[1])
    at += length[0].length
    let part = ""
    while (part.length < size && at < body.length) {
      if (body[at] === "_" && body[at + 1] === "u") {
        part += "_"
        at += 2
      } else {
        part += body[at] ?? ""
        at += 1
      }
    }
    if (part.length !== size) return undefined
    parts.push(spaced(part))
    if (at < body.length) {
      if (body[at] !== "_") return undefined
      at += 1
    }
  }
  const last = parts.at(-1)
  if (last === undefined) return undefined
  return [...parts.slice(0, -1).map((link) => `${link}'s`), last].join(" ")
}

export const derivedMetricWords = (name: string): string | undefined => {
  const match = /^analysis\.object_[0-9a-f]+\.([a-z0-9_]+)\.(by|as_of)_(.+)$/.exec(name)
  if (match === null) return undefined
  const [, property = "", kind, time = ""] = match
  const measured = capital(spaced(property))
  return kind === "as_of" ? `${measured}, as of ${pathWords(time) ?? spaced(time)}` : measured
}

export const words = (name: string): string => {
  const derived = derivedMetricWords(name)
  if (derived !== undefined) return derived
  const last = name.slice(name.lastIndexOf(".") + 1)
  return capital(pathWords(last) ?? spaced(last))
}

const DATE = new Intl.DateTimeFormat("en-GB", { day: "numeric", month: "short", year: "numeric", timeZone: "UTC" })
const CLOCK = new Intl.DateTimeFormat("en-GB", { day: "numeric", month: "short", year: "numeric", hour: "2-digit", minute: "2-digit", hourCycle: "h23", timeZone: "UTC" })

export const day = (instant: string | number): string => DATE.format(new Date(instant))

export const stamp = (instant: string | number): string => `${CLOCK.format(new Date(instant))} UTC`

export const DAY_MS = 86_400_000

export const period = (window: { readonly start: string; readonly end: string }): string => `${day(window.start)} – ${day(Date.parse(window.end) - DAY_MS)}`

export const groupDigits = (text: string): string => {
  const match = /^(-?)(\d+)(\.\d+)?(.*)$/s.exec(text)
  if (match === null) return text
  const [, sign = "", whole = "", fraction = "", rest = ""] = match
  return `${sign}${whole.replace(/\B(?=(\d{3})+(?!\d))/g, ",")}${fraction}${rest}`
}

export const percent = (text: string, digits = 2): string => {
  const match = /^(-?)(\d+)(?:\.(\d+))?$/.exec(text)
  if (match === null) return text
  const [, sign = "", whole = "0", fraction = ""] = match
  const scaled = (BigInt(whole + fraction) * 10n ** BigInt(2 + digits + 1)) / 10n ** BigInt(fraction.length)
  const rounded = (scaled + 5n) / 10n
  const text10 = rounded.toString().padStart(digits + 1, "0")
  const integer = text10.slice(0, text10.length - digits)
  const decimals = text10.slice(text10.length - digits)
  return `${sign === "-" && rounded !== 0n ? "-" : ""}${integer}${digits > 0 ? `.${decimals}` : ""}%`
}

export const isoInstant = (ms: number): string => new Date(ms).toISOString().replace(".000Z", "Z")

export const shortTime = (ms: number): string => new Date(ms).toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit" })

export const savedAt = (ms: number): string => new Date(ms).toLocaleString("en-GB", { dateStyle: "medium", timeStyle: "short" })
