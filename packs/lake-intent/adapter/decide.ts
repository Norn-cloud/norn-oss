import type { resolver, Scope } from "./resolve.ts"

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

export const maxDecisionUnits = 32000

function entries(tasks: Tasks, text: string) {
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

type Question = { type: "choice"; instructions: string; criteria: Record<string, string> }
type Media = { images?: string[]; audio?: string[]; videos?: string[] }
const model = "@cf/cloudflare/clef-omni"
export type Inference = (
  id: typeof model,
  body: { model: "clef-omni"; state: string; questions: Record<string, Question> } & Media,
) => Promise<unknown>

function record(x: unknown): Record<string, unknown> {
  if (!x || typeof x !== "object" || Array.isArray(x)) throw Error("Invalid decision response")
  return x as Record<string, unknown>
}
function probability(x: unknown) {
  if (typeof x !== "number" || !Number.isFinite(x) || x < 0 || x > 1) throw Error("Invalid probability")
  return x
}

export async function clef(run: Inference, revision: string, tasks: Tasks, state: string, media: Media = {}) {
  if (!revision.trim()) throw Error("Missing model revision")
  const questions: Record<string, Question> = Object.fromEntries(
    entries(tasks, state).map(([name, task]) => [
      name,
      {
        type: "choice",
        instructions: task.question,
        criteria: {
          ...Object.fromEntries(Object.entries(task.choices).map(([k, v]) => [k, v.description])),
          other: "Unclear or none of these",
        },
      },
    ]),
  )
  const { audio, images, videos } = media
  const answers = record(
    record(
      await run(model, {
        model: "clef-omni",
        state,
        questions,
        ...(audio ? { audio } : {}),
        ...(images ? { images } : {}),
        ...(videos ? { videos } : {}),
      }),
    ).answers,
  )
  return Object.fromEntries(
    Object.entries(questions).map(([name, q]) => {
      const answer = record(answers[name])
      const probs = record(answer.probabilities)
      const ranked = Object.keys(q.criteria)
        .map((k) => ({ choice: k, score: probability(probs[k]) }))
        .sort((a, b) => b.score - a.score)
      const first = ranked[0]!
      if (
        ranked.length !== Object.keys(probs).length ||
        Math.abs(ranked.reduce((n, x) => n + x.score, 0) - 1) > 0.001 ||
        !ranked.some((x) => x.choice === answer.choice && x.score === first.score)
      )
        throw Error("Unexpected decision")
      const confidence = probability(answer.confidence)
      const abstention =
        first.choice === "other"
          ? "none_of_the_choices"
          : first.score - ranked[1]!.score < 0.2
            ? "close_scores"
            : first.score < 0.7
              ? "weak_signal"
              : null
      return [
        name,
        { model, revision, choice: abstention ? null : first.choice, abstention, confidence, ranked },
      ]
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

type ClassifierGrant = { revision: string; tasks: Tasks; state: string; media?: Media }
export async function classify(
  adapter: ReturnType<typeof resolver>,
  scope: Scope,
  ref: string,
  authorize: (principal: Readonly<Scope>, observation: string, digest: string) => ClassifierGrant | undefined,
  run: Inference,
) {
  const principal = Object.freeze({ ...scope })
  const plan = adapter.inspect(principal, ref)
  const grant = authorize(principal, plan.id, plan.source.digest)
  if (!grant?.revision) throw Error("Unavailable")
  const revision = grant.revision
  const decisions = await clef(run, revision, grant.tasks, grant.state, grant.media)
  const current = adapter.inspect(principal, ref)
  if (
    current.revision !== plan.revision ||
    authorize(principal, plan.id, plan.source.digest)?.revision !== revision
  )
    throw Error("Stale decision")
  return { id: plan.id, revision: plan.revision, decisions }
}
