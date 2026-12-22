let company = "UTC"
const formats = new Map<string, Intl.DateTimeFormat>()

export function setCompanyZone(timeZone: string) { company = timeZone }

export const companyZone = () => company

export function zoneOffset(at: number, timeZone = company) {
  if (timeZone === "UTC") return 0
  let format = formats.get(timeZone)
  if (!format) formats.set(timeZone, format = new Intl.DateTimeFormat("en-US", {
    timeZone, hourCycle: "h23", year: "numeric", month: "2-digit", day: "2-digit", hour: "2-digit", minute: "2-digit", second: "2-digit",
  }))
  const fields = format.formatToParts(new Date(at)), part = (type: string) => Number(fields.find(item => item.type === type)?.value)
  return Date.UTC(part("year"), part("month") - 1, part("day"), part("hour"), part("minute"), part("second")) - Math.floor(at / 1000) * 1000
}

export function wallInstant(wall: number, timeZone = company) {
  const first = wall - zoneOffset(wall, timeZone), second = wall - zoneOffset(first, timeZone)
  return second + zoneOffset(second, timeZone) === wall ? second : Math.max(first, second)
}

export function wallTime(value: string): string {
  const at = company !== "UTC" && /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}(?::\d{2}(?:\.\d+)?)?(?:Z|[+-]\d{2}:\d{2})$/.test(value) ? Date.parse(value) : NaN
  return Number.isFinite(at) ? new Date(at + zoneOffset(at)).toISOString().slice(0, 19) : value
}

export const wallText = (at: number) => new Date(at + zoneOffset(at)).toISOString().slice(0, 19)
