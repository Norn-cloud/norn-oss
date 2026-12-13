import { Result } from "effect"
import { ValidationError } from "../validation.ts"
/** A source message as a Widget UX contract carries it. */
export interface Message {
  readonly msg: { readonly id: string; readonly source: string; readonly context?: string }
}

const OFFSET = 0xcbf29ce484222325n
const PRIME = 0x100000001b3n
const MASK = 0xffffffffffffffffn
const encoder = new TextEncoder()

/**
 * A message's stable id: `m` and the 64-bit FNV-1a hash, in lowercase hex, of the UTF-8 bytes of its
 * context (empty when it has none), U+0000, and its source text (`norn_ir::message_id`). A text or
 * context holding U+0000 has no id: the separator would be ambiguous, so two messages could share one.
 */
export function messageId(source: string, context?: string): string {
  return Result.getOrThrowWith(Result.gen(function* () {
    if (source.includes("\u0000") || (context ?? "").includes("\u0000")) return yield* Result.fail(new ValidationError("a message's text and context must not hold U+0000"))
    let hash = OFFSET
    const bytes = encoder.encode(`${context ?? ""}\u0000${source}`)
    for (const byte of bytes) hash = ((hash ^ BigInt(byte)) * PRIME) & MASK
    return `m${hash.toString(16).padStart(16, "0")}`
  }), error => error)
}

/** A source message: `msg("Retry")`, or `msg("Close", { context: "a dialog's close control" })`. */
export function msg(source: string, options: { readonly context?: string } = {}): Message {
  const context = options.context
  return { msg: { id: messageId(source, context), source, ...(context === undefined ? {} : { context }) } }
}

/** Whether `text` is a source message rather than locale-keyed text. */
export function isMessage(text: unknown): text is Message {
  if (typeof text !== "object" || text === null || Array.isArray(text)) return false
  const message = (text as { readonly msg?: unknown }).msg
  if (typeof message !== "object" || message === null || Array.isArray(message)) return false
  const { id, source } = message as { readonly id?: unknown; readonly source?: unknown }
  return typeof id === "string" && typeof source === "string"
}
