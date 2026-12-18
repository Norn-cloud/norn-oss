import type { NornTransport } from "../../tools/norn-ts/src/client/http.ts"

export type RequestArgs = {
  readonly kind: "leave" | "help"
  readonly observation: string
  readonly start: string
  readonly end: string
  readonly priority: string
  readonly queue: string
}

const validDate = (value: string) => {
  if (!/^\d{4}-\d{2}-\d{2}$/u.test(value)) return false
  const date = new Date(value + "T00:00:00.000Z")
  return Number.isFinite(date.valueOf()) && date.toISOString().slice(0, 10) === value
}

const matches = (loaded: unknown, args: RequestArgs) => {
  if (typeof loaded !== "object" || loaded === null || !("values" in loaded)) return false
  const record = loaded.values
  return (
    typeof record === "object" &&
    record !== null &&
    "id" in record &&
    record.id === args.observation &&
    "kind" in record &&
    record.kind === args.kind &&
    "observation" in record &&
    record.observation === args.observation &&
    "start" in record &&
    record.start === args.start &&
    "end" in record &&
    record.end === args.end &&
    "priority" in record &&
    record.priority === args.priority &&
    "queue" in record &&
    record.queue === args.queue
  )
}

export async function submitRequest(
  transport: NornTransport,
  args: RequestArgs,
): Promise<{ id: string; receipt: string }> {
  if (!args.observation.trim() || args.observation.length > 256) throw new Error("Unavailable")
  if (args.kind === "leave") {
    if (!validDate(args.start) || !validDate(args.end) || args.start > args.end) throw new Error("Unavailable")
    if (args.queue !== "people") throw new Error("Unavailable")
  } else if (args.start !== "" || args.end !== "" || args.queue !== "accounts") {
    throw new Error("Unavailable")
  }
  if (args.priority !== "urgent" && args.priority !== "routine") throw new Error("Unavailable")

  const input = {
    kind: args.kind,
    observation: args.observation,
    start: args.start,
    end: args.end,
    priority: args.priority,
    queue: args.queue,
  }
  const idempotencyKey = "request-" + args.observation
  let receipt: string | undefined
  for (let attempt = 0; attempt < 2; attempt++) {
    const result = await transport.submit(
      "requests.submit",
      { ids: { request: args.observation }, input, idempotencyKey },
      { idempotencyKey },
    )
    if (result.ok) {
      if (typeof result.receiptHash !== "string" || !result.receiptHash) throw new Error("Unavailable")
      receipt = result.receiptHash
      break
    }
    if (!result.refusal.retryable) throw Error("Request refused")
  }
  if (receipt === undefined) throw new Error("Unavailable")

  const stored = await transport.load("requests.Request", args.observation)
  if (!matches(stored, args)) throw new Error("Unavailable")
  return { id: args.observation, receipt }
}
