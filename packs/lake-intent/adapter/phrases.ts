export type Choices = Readonly<Record<string, { description: string; phrases: readonly string[] }>>
export type Tasks = Readonly<Record<string, { question: string; choices: Choices }>>

function words(value: string) {
  return (
    value
      .normalize("NFKC")
      .toLowerCase()
      .match(/[\p{L}\p{M}\p{N}]+/gu)
      ?.join(" ") ?? ""
  )
}

export function phrasePattern(text: string | undefined) {
  if (!text) return null
  const words = text.match(/[\p{L}\p{M}\p{N}]+/gu)
  if (!words?.length) return null
  return new RegExp(
    String.raw`(?<![\p{L}\p{M}\p{N}])` +
      words.join(String.raw`[^\p{L}\p{M}\p{N}\n\r]{1,8}`) +
      String.raw`(?![\p{L}\p{M}\p{N}])`,
    "iu",
  )
}

export const maxDecisionUnits = 32000

export function entries(tasks: Tasks, text: string) {
  const rows = Object.entries(tasks)
  if (text.length > maxDecisionUnits || rows.length === 0 || rows.length > 12)
    throw Error("Invalid task window")
  for (const [name, task] of rows) {
    const keys = Object.keys(task.choices)
    if (
      !keys.length ||
      keys.length > 32 ||
      keys.includes("other") ||
      ![name, ...keys].every((k) => /^[a-z][a-z0-9_]{0,62}$/.test(k))
    )
      throw Error("Invalid choice set")
  }
  return rows
}

export function suggest(tasks: Tasks, text: string, typing = false) {
  const state = " " + words(text)
  return Object.fromEntries(
    entries(tasks, text).map(([name, task]) => {
      const matches = Object.entries(task.choices).flatMap(([choice, option]) => {
        const reason = option.phrases.find((p) => {
          const phrase = words(p)
          if (!phrase) return false
          if ((state + " ").includes(" " + phrase + " ")) return true
          if (!typing) return false
          const tail = state.slice(-phrase.length)
          return Array.from(tail.matchAll(/ /g)).some((m) => {
            const prefix = tail.slice(m.index + 1)
            return prefix.length >= 3 && phrase.startsWith(prefix)
          })
        })
        return reason ? [{ choice, reason }] : []
      })
      return [name, { model: "phrases/1", choice: matches.length === 1 ? matches[0]!.choice : null, matches }]
    }),
  )
}

export function weekends(instant: string, timeZone: string, firstDay: number) {
  if (!Number.isInteger(firstDay) || firstDay < 0 || firstDay > 6 || !instant.endsWith("Z"))
    throw Error("Invalid calendar")
  const date = new Intl.DateTimeFormat("en-CA", {
    timeZone,
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
  }).format(new Date(instant))
  const local = new Date(date + "T00:00:00Z")
  const offset = (firstDay + 7 - local.getUTCDay()) % 7
  const day = (n: number) => new Date(local.getTime() + n * 86400000).toISOString().slice(0, 10)
  return [offset, offset + 7].map((n) => ({ start: day(n), end: day(n + 1) }))
}
