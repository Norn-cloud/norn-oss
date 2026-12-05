export const humanize = (id: string): string => {
  const last = id.slice(id.lastIndexOf(".") + 1).replace(/([a-z])([A-Z])/g, "$1 $2").replaceAll(/[_-]+/g, " ").trim()
  return last.length === 0 ? id : last.charAt(0).toUpperCase() + last.slice(1).toLowerCase()
}

export const when = (ms: number): string => new Date(ms).toLocaleString("en-US", { dateStyle: "medium", timeStyle: "short" })

const date = new Intl.DateTimeFormat("en-GB", { day: "numeric", month: "short", year: "numeric", timeZone: "UTC" })
export const day = (instant: string | number): string => date.format(new Date(instant))

const clock = new Intl.DateTimeFormat("en-GB", { day: "numeric", month: "short", year: "numeric", hour: "2-digit", minute: "2-digit", hourCycle: "h23", timeZone: "UTC" })
export const stamp = (instant: string | number): string => `${clock.format(new Date(instant))} UTC`

export const groupDigits = (value: string): string => {
  const match = /^(-?)(\d+)(\.\d+)?(.*)$/s.exec(value)
  if (match === null) return value
  const [, sign = "", whole = "", fraction = "", rest = ""] = match
  return `${sign}${whole.replace(/\B(?=(\d{3})+(?!\d))/g, ",")}${fraction}${rest}`
}

export const percent = (value: string, digits = 2): string => {
  const match = /^(-?)(\d+)(?:\.(\d+))?$/.exec(value)
  if (match === null) return value
  const [, sign = "", whole = "0", fraction = ""] = match
  const scaled = (BigInt(whole + fraction) * 10n ** BigInt(2 + digits + 1)) / 10n ** BigInt(fraction.length)
  const rounded = (scaled + 5n) / 10n
  const digitsText = rounded.toString().padStart(digits + 1, "0")
  const integer = digitsText.slice(0, digitsText.length - digits)
  const decimals = digitsText.slice(digitsText.length - digits)
  const negative = sign === "-" && rounded !== 0n
  return `${negative ? "-" : ""}${integer}${digits > 0 ? `.${decimals}` : ""}%`
}

export const FRESHNESS: Readonly<Record<string, { readonly label: string; readonly meaning: string }>> = {
  exact: { label: "Up to date", meaning: "Every source is complete and current." },
  fresh: { label: "Up to date", meaning: "Every source is complete, within the allowed delay." },
  stale: { label: "Out of date", meaning: "Sources are complete but older than allowed." },
  incomplete: { label: "Incomplete", meaning: "Some inputs are missing or were left out." },
}

export const SUPPRESSED = "Suppressed: fewer than 3 records"
export const NO_DATA_CELL = "This workspace has no data cell yet."
export const flowWords = (ruleId: string, title: string | null): string => title ?? humanize(ruleId.replace(/\.flow\.rule$/, ""))
