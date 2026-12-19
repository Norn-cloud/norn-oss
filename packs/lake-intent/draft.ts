import { phrasePattern, suggest, weekends, type Tasks } from "./adapter/phrases.ts"

export const maxMessageUnits = 750
export const occurredOn = "2026-12-17T20:00:00.000Z"
export const tasks = {
  intent: {
    question: "What is the sender trying to do?",
    choices: {
      leave: { description: "Request time off", phrases: ["time off", "take leave", "vacation", "annual leave", "day off", "PTO"] },
      transfer: { description: "Report a transfer", phrases: ["sent", "transferred", "paid"] },
      help: {
        description: "Get help with access",
        phrases: ["can't sign in", "locked out", "cannot log in", "sign-in help"],
      },
    },
  },
  priority: {
    question: "What impact is reported?",
    choices: {
      urgent: {
        description: "Service interruption affecting many people",
        phrases: ["all customers", "everyone is blocked"],
      },
      routine: { description: "Non-urgent or informational", phrases: ["no rush", "for reference"] },
    },
  },
  queue: {
    question: "Who should review this?",
    choices: {
      accounts: { description: "Account support", phrases: ["sign in", "log in", "locked out"] },
      people: { description: "Employee services", phrases: ["time off", "take leave"] },
      payments: { description: "Payments support", phrases: ["transfer", "sent", "paid"] },
    },
  },
} satisfies Tasks

const stamp = (d: string) =>
  new Date(d).toLocaleDateString("en-GB", { month: "short", day: "numeric", timeZone: "UTC" })
function calendar(start: string) {
  const first = Date.parse(start + "T00:00:00Z")
  return ["M", "T", "W", "T", "F", "S", "S"].map((day, i) => ({
    id: String(i),
    day,
    value: String(new Date(first + (i - 4) * 86400000).getUTCDate()),
    marked: i === 4 || i === 5,
  }))
}

function datePhrases(text: string) {
  return [...text.matchAll(/\b(?:next\s+weekend|\d{4}-\d{2}-\d{2}(?:\s+to\s+\d{4}-\d{2}-\d{2})?)\b/gi)]
}

export function datesFor(text: string, instant: string) {
  const matches = datePhrases(text)
  if (matches.length !== 1) return []
  const phrase = matches[0]![0]
  if (/^next/i.test(phrase)) return weekends(instant, "Africa/Cairo", 5)
  const [start, until] = phrase.split(/\s+to\s+/i)
  const end = until ?? start
  if (!start || !end || start > end) return []
  for (const iso of [start, end]) {
    const ms = Date.parse(iso + "T00:00:00Z")
    if (!Number.isFinite(ms) || new Date(ms).toISOString().slice(0,10) !== iso) return []
  }
  return [{start, end}]
}

export function monthGrid(offset: number, start: string, end: string) {
  const instant = new Date(occurredOn)
  const first = new Date(Date.UTC(instant.getUTCFullYear(), instant.getUTCMonth() + offset, 1))
  const month = first.toLocaleDateString("en-GB", { month: "long", year: "numeric", timeZone: "UTC" })
  const before = (first.getUTCDay() + 6) % 7
  const days = new Date(Date.UTC(first.getUTCFullYear(),first.getUTCMonth()+1,0)).getUTCDate()
  const weeks = Array.from({length:Math.ceil((days+before)/7)}, (_, week) => ({
    id: String(week),
    days: Array.from({length:7}, (_, i) => {
      const index = week * 7 + i - before
      const day = new Date(first.valueOf() + 86400000 * index)
      const id = day.toISOString().slice(0,10)
      return {
        id, label:String(day.getUTCDate()), visible:index >= 0 && index < days,
        spoken:day.toLocaleDateString("en-GB",{dateStyle:"full",timeZone:"UTC"}),
        today:id === occurredOn.slice(0,10), selected:id === start || id === end,
        between:!!end && id > start && id < end,
      }
    }),
  }))
  const summary = start ? stamp(start) + (end && end !== start ? " – " + stamp(end) : "") : ""
  return { month, weeks, summary, days:["M","T","W","T","F","S","S"].map((day,i)=>({id:String(i),day})) }
}

export function requestOptions(kind: string, text: string, instant: string) {
  if (kind === "leave") {
    const dates = datesFor(text,instant)
    return dates.map((w, index) => {
      const detail = stamp(w.start) + (w.end === w.start ? "" : " – " + stamp(w.end))
      return {
        id: w.start,
        title: dates.length === 1 ? detail : index ? "Following weekend" : "This weekend",
        detail: dates.length === 1 ? detail : "Fri " + stamp(w.start) + " – Sat " + stamp(w.end),
        week: dates.length === 1 ? [] : calendar(w.start),
        chip: "",
      }
    })
  }
  if (kind === "help")
    return [
      { id: "urgent", title: "Urgent", detail: "Many people are blocked", chip: "", week: [] },
      { id: "routine", title: "Routine", detail: "An individual access issue", chip: "", week: [] },
    ]
  return []
}

export function draftIntent(value: string, mine: boolean) {
  const text = value.trim()
  const hint = {
    highlights: [] as { role: "intent" | "choice"; start: number; end: number }[],
    context: "",
    kind: "",
    prompt: "",
    options: [] as ReturnType<typeof requestOptions>,
    canSave: false,
  }
  if (value.length > maxMessageUnits) return { ...hint, prompt: "Use up to " + maxMessageUnits + " characters." }
  if (!text) return hint
  const { intent } = suggest(tasks, text)
  if (!intent || intent.matches.length > 1) return { ...hint, prompt: "Write one request at a time." }
  const kind = intent.choice ?? ""
  if (kind && (kind === "transfer") === mine)
    return { ...hint, prompt: mine ? "Open Operations to match a payment." : "Open My desk to send a request." }
  const when = mine && (!kind || kind === "leave") ? datePhrases(value) : []
  const request = mine ? phrasePattern(intent.matches[0]?.reason)?.exec(value) : null
  if (request)
    hint.highlights.push({ role: "intent", start: request.index, end: request.index + request[0].length })
  if (when.length === 1) {
    const date = when[0]!
    hint.highlights.push({ role: "choice", start: date.index, end: date.index + date[0].length })
  }
  if (!kind) return { ...hint, canSave: true }
  if (!mine) return { ...hint, kind, canSave: true }
  if (when.length > 1) return { ...hint, prompt: "Choose a single date range." }
  const options = requestOptions(kind, text, occurredOn)
  if (!options.length)
    return { ...hint, kind, canSave: true, prompt: when.length ? "Check the dates." : "" }
  if (kind === "help") return { ...hint, kind, options, prompt: "How urgent is it?" }
  const context = new Date(occurredOn).toLocaleDateString("en-GB", {
    timeZone: "Africa/Cairo",
    weekday: "short",
    day: "numeric",
    month: "short",
  })
  return {
    ...hint,
    kind,
    options,
    context: context + " · Cairo",
    prompt: options.length === 1 ? "Confirm dates" : "Which weekend?",
  }
}
