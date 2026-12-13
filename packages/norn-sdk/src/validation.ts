import { Data } from "effect"

export class ValidationError extends Data.TaggedError("ValidationError")<{ message: string; cause?: unknown }> {
  constructor(message: string, options?: ErrorOptions) { super({ message, ...options }) }
}
