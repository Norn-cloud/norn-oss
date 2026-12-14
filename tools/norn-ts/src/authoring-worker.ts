import { Cause, Effect } from "effect"
import { parentPort, workerData, type MessagePort } from "node:worker_threads"
import { resolve } from "node:path"
import type { API } from "tsrs/async"
import { isStringLiteral, isNoSubstitutionTemplateLiteral, NodeFlags } from "tsrs/ast"
import { AuthoringSyntaxError, lowerAuthoring } from "./authoring-sugar.ts"
import type { ParseReply } from "./authoring-parser.ts"

const { ready, port }: { ready: Int32Array; port: MessagePort } = workerData
let api: API | undefined

function parse(file: string, text: string, lower: boolean) {
  return Effect.gen(function* () {
    api ??= new (yield* Effect.promise(() => import("tsrs/async"))).API()
    const compiler = api
    const lease = yield* Effect.acquireRelease(
      Effect.promise(() => compiler.createSourceFile(resolve(file), text)),
      resource => Effect.promise(() => resource.dispose()),
    )
    const source = lease.sourceFile
    const lowered = lower ? lowerAuthoring(source, text) : undefined
    if (lowered && source.flags & NodeFlags.ThisNodeOrAnySubNodesHasError) {
      const result = yield* Effect.promise(() => compiler.transpileModule(text, { fileName: file, reportDiagnostics: true }))
      return yield* new AuthoringSyntaxError(source, result.diagnostics?.[0]?.text ?? "Invalid TypeScript syntax")
    }
    const imports = source.imports.filter(node => isStringLiteral(node) || isNoSubstitutionTemplateLiteral(node))
      .sort((a, b) => a.pos - b.pos).map(node => node.text)
    return { imports, lowered }
  }).pipe(Effect.scoped)
}

parentPort!.on("message", ({ file, text, lower }: { file: string; text: string; lower: boolean }) => {
  const reply = Effect.catchCause(parse(file, text, lower), cause => {
    const error = Cause.squash(cause)
    return Effect.succeed<ParseReply>(error instanceof AuthoringSyntaxError ? { diagnostic: error.diagnostic } : { error: String(error) })
  })
  return Effect.runPromise(Effect.ensuring(Effect.map(reply, result => port.postMessage(result)), Effect.sync(() => {
    Atomics.store(ready, 0, 1)
    Atomics.notify(ready, 0)
  })))
})
