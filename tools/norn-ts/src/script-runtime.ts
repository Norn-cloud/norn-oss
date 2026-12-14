import { Console, Context, Effect, Option, Schema } from "effect"

export { Clock, Console, Context, Data, Effect, Layer, Option, Result, Schema } from "effect"
export { environment } from "./environment.ts"

const json = Schema.fromJsonString(Schema.Unknown)
export const decodeJson = Schema.decodeUnknownSync(json)
export const jsonOrText = (text: string) => Option.getOrElse(Schema.decodeUnknownOption(json)(text), () => text)
export const printLine = (line: string) => Effect.runSync(Console.log(line))

export const service = <A extends { close: Effect.Effect<unknown> }, E>(acquire: Effect.Effect<A, E>) =>
  Effect.acquireRelease(acquire, resource => resource.close)

export const Http = Context.Reference<typeof fetch>("norn/scripts/Http", { defaultValue: () => globalThis.fetch })
export const request = (url: string, init?: RequestInit) =>
  Effect.flatMap(Http, send => Effect.tryPromise(() => send(url, init)))
