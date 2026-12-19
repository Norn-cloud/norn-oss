import type { resolver, Scope } from "./resolve.ts"

import { entries, type Tasks } from "./phrases.ts"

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
