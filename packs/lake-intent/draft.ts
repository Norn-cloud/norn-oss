import { phrasePattern, suggest, weekends, type Tasks } from "./adapter/phrases.ts"

export const maxMessageUnits = 750
export const occurredOn = "2026-12-17T20:00:00.000Z"
export const tasks = {
  intent: {
    question: "What is the sender trying to do?",
    choices: {
      leave: { description: "Request time off", phrases: ["time off", "take leave", "vacation"] },
      transfer: { description: "Report a transfer", phrases: ["sent", "transferred", "paid"] },
      help: {
        description: "Get help with access",
        phrases: ["can't sign in", "locked out", "cannot log in"],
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

// Use the original message for the offsets. Normalization can move a span.
function weekendPhrases(text: string) {
  return [...text.matchAll(/\bnext\s+weekend\b/gi)]
}

export function requestOptions(kind: string, text: string, instant: string) {
  if (kind === "leave" && weekendPhrases(text).length === 1)
    return weekends(instant, "Africa/Cairo", 5).map((w, index) => ({
      id: w.start,
      title: index ? "Following weekend" : "This weekend",
      detail: "Fri " + stamp(w.start) + " – Sat " + stamp(w.end),
      week: calendar(w.start),
      chip: "",
    }))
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
    completion: "",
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
  const when = mine && (!kind || kind === "leave") ? weekendPhrases(value) : []
  const request = mine ? phrasePattern(intent.matches[0]?.reason)?.exec(value) : null
  if (request)
    hint.highlights.push({ role: "intent", start: request.index, end: request.index + request[0].length })
  if (when.length === 1) {
    const date = when[0]!
    hint.highlights.push({ role: "choice", start: date.index, end: date.index + date[0].length })
  }
  if (!kind) {
    const target = suggest(tasks, text, true).intent
    if (!target?.choice || (target.choice === "transfer") === mine) return { ...hint, canSave: true }
    const phrase = target.matches[0]!.reason
    for (let n = Math.min(phrase.length, text.length); n >= 3; n--) {
      if (text.length !== n && !/\s/.test(text[text.length - n - 1]!)) continue
      if (text.toLowerCase().replaceAll("’", "'").endsWith(phrase.slice(0, n))) {
        const completion = text + phrase.slice(n)
        if (completion.length <= maxMessageUnits) return { ...hint, completion }
      }
    }
    return { ...hint, canSave: true }
  }
  if (!mine) return { ...hint, kind, canSave: true }
  if (when.length > 1) return { ...hint, prompt: "Choose one weekend at a time." }
  const options = requestOptions(kind, text, occurredOn)
  if (!options.length) {
    const ending = " next weekend"
    for (let length = ending.length - 1; length >= 0; length--) {
      if (!text.toLowerCase().endsWith(ending.slice(0, length))) continue
      const base = text.slice(0, text.length - length)
      if (base.length + ending.length > maxMessageUnits) continue
      if (/\b(?:time off|take leave|vacation)(?: for)?$/i.test(base))
        return { ...hint, kind, completion: base + ending }
    }
    return { ...hint, kind, canSave: true, prompt: "Try “next weekend” for a choice of dates." }
  }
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
    prompt: "Which weekend?",
  }
}
