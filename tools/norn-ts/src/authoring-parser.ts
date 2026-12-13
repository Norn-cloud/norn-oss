import { Data, Effect } from "effect"
import { accessSync } from "./file-system.ts"
import { MessageChannel, receiveMessageOnPort, Worker } from "node:worker_threads"
import type { Diagnostic } from "./native-compiler.ts"
import type { Lowered } from "./authoring-sugar.ts"

export type ParseResult = { imports: string[]; lowered: Lowered | undefined } | { diagnostic: Diagnostic }
export type ParseReply = ParseResult | { error: string }

// The native compiler has synchronous callers. Bun lacks the Node pipe descriptors
// tsrs/sync needs, so keep one asynchronous compiler session on a worker.
function startParser() {
  const entry = new URL("./authoring-worker.ts", import.meta.url)
  accessSync(entry)
  const { port1, port2 } = new MessageChannel()
  const ready = new Int32Array(new SharedArrayBuffer(4))
  const worker = new Worker(entry, {
    workerData: { ready, port: port2 }, transferList: [port2],
  })
  // Error and exit events can arrive after a synchronous timeout. Never
  // invalidate a replacement session when the old worker finally exits.
  const retire = () => {
    port1.close()
    if (parser?.worker === worker) parser = undefined
  }
  worker.once("error", retire)
  worker.once("exit", retire)
  worker.unref()
  port1.unref()
  return { worker, ready, port: port1 }
}

class ParserFailure extends Data.TaggedError("ParserFailure")<{ message: string }> {}

let parser: ReturnType<typeof startParser> | undefined
const cache = new Map<string, { text: string; result: ParseResult }>()

export function parseAuthoring(file: string, text: string): ParseResult {
  // Relative specifiers always contain ./ or an escape. The native frontend
  // still checks every file, including those that need no staging or lowering.
  // The AST owns the shorthand vocabulary, including escaped identifiers.
  const lower = !file.endsWith(".d.ts") && (text.includes("@norn/authoring") || text.includes("\\"))
  if (!lower && !text.includes("./") && !text.includes("\\")) return { imports: [], lowered: undefined }
  const cached = cache.get(file)
  if (cached?.text === text) return structuredClone(cached.result)
  const { worker, ready, port } = parser ??= startParser()
  const reply = Effect.runSync(Effect.gen(function* () {
    Atomics.store(ready, 0, 0)
    worker.postMessage({ file, text, lower })
    if (Atomics.wait(ready, 0, 0, 10_000) === "timed-out") {
      return yield* new ParserFailure({ message: `Authoring parser timed out after 10s for ${file}` })
    }
    const message: ParseReply | undefined = receiveMessageOnPort(port)?.message
    if (!message) return yield* new ParserFailure({ message: `Authoring parser returned no result for ${file}` })
    if ("error" in message) return yield* new ParserFailure({ message: `Authoring parser failed for ${file}: ${message.error}` })
    return message
  }).pipe(Effect.onError(() => Effect.sync(() => {
    parser = undefined
    port.close()
    void worker.terminate()
  }))))
  // Retain small successful results only. Resolve dependencies afresh on every call.
  if ("imports" in reply && text.length <= 32_768 && (reply.lowered?.text.length ?? 0) <= 65_536) {
    if (cache.size >= 64) cache.delete(cache.keys().next().value!)
    cache.set(file, { text, result: structuredClone(reply) })
  }
  return reply
}
