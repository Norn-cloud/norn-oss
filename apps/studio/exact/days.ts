export const dayMs = 86400000
const dayOnly = /^\d{4}-\d{2}-\d{2}$/

export const dayNumber = (day: string) => Date.parse(day + "T00:00:00Z") / dayMs
export const dayText = (value: number) => new Date(value * dayMs).toISOString().slice(0, 10)
export const dayWords = (locale: string, options: Intl.DateTimeFormatOptions) => new Intl.DateTimeFormat((/^en(-|$)/i.test(locale) ? "en-GB" : locale) + "-u-ca-gregory-nu-latn", { timeZone: "UTC", ...options })

export function dayOf(value: string) {
  if (!dayOnly.test(value) || !Number.isFinite(dayNumber(value)) || dayText(dayNumber(value)) !== value) throw TypeError("Unreadable calendar day " + value)
  return dayNumber(value)
}

export function localDay(value: string) {
  if (dayOnly.test(value)) return dayText(dayOf(value))
  const date = new Date(value)
  if (!Number.isFinite(date.getTime())) throw TypeError("Unreadable calendar day " + value)
  return [date.getFullYear(), String(date.getMonth() + 1).padStart(2, "0"), String(date.getDate()).padStart(2, "0")].join("-")
}

export function weekFrom(day: string, weekStart: number) {
  if (!Number.isInteger(weekStart) || weekStart < 0 || weekStart > 6) throw RangeError("A week starts on day 0 to 6")
  const at = dayOf(day)
  return dayText(at - (new Date(at * dayMs).getUTCDay() - weekStart + 7) % 7)
}
