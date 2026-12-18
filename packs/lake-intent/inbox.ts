import { maxDecisionUnits, suggest, weekends, type Tasks } from "./adapter/decide.ts"
import { resolver, scopedReader, sha, type Observation, type Target } from "./adapter/resolve.ts"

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
export const scope = { org: "org_demo", environment: "dev", tenant: "example", actor: "reviewer_1" }
export const transfers: Target[] = ["east", "west"].map((id) => ({
  id,
  revision: "1",
  label: "Ahmed · " + id + " site",
  signals: [
    { field: "name", values: ["Ahmed"], required: true },
    { field: "site", values: [id], exclusive: true },
    { field: "amount", values: ["5000"], exclusive: true, required: true },
  ],
}))
export const occurredOn = "2026-12-17T20:00:00.000Z"
export function message(text: string): Observation {
  return {
    source: "message",
    record: "m1",
    occurredOn,
    recordedAt: "2026-12-17T20:00:01.000Z",
    extractor: "text/1",
    digest: sha(text),
    segments: [{ kind: "text", text }],
  }
}

export function preview(source: Observation) {
  const read = scopedReader(
    scope,
    new Map([[source.record, source]]),
    new Map([[source.record, transfers]]),
    true,
  )
  const { id, reason, options, revision } = resolver(read).inspect(scope, source.record)
  const text = source.segments.map((s) => s.text).join("\n")
  const phraseStatus = text.length > maxDecisionUnits ? "input_too_long" : "ready"
  const decisions: ReturnType<typeof suggest> = phraseStatus === "ready" ? suggest(tasks, text) : {}
  const dates =
    decisions.intent?.choice === "leave" && /\bnext weekend\b/i.test(text)
      ? weekends(source.occurredOn, "Africa/Cairo", 5)
      : undefined
  return { id, revision, reason, options, decisions, phraseStatus, dates, extractor: source.extractor }
}

if (import.meta.main) {
  const [arg, ...rest] = Bun.argv.slice(2)
  if (arg === "--media") {
    const { digest, extractor, segments } = await Bun.file(rest[0]!).json()
    console.log(
      JSON.stringify(
        preview({ ...message(""), source: "media", record: digest, digest, extractor, segments }),
        null,
        2,
      ),
    )
  } else if (arg === "--typing") {
    console.log(suggest(tasks, rest.join(" "), true))
  } else {
    console.log(
      JSON.stringify(
        preview(message([arg, ...rest].join(" ") || "I sent Ahmed 5k for site expenses")),
        null,
        2,
      ),
    )
  }
}
