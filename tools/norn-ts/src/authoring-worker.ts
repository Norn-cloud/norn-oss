import { parentPort, workerData, type MessagePort } from "node:worker_threads"
import { resolve } from "node:path"
import type { API } from "tsrs/async"
import { isStringLiteral, isNoSubstitutionTemplateLiteral, NodeFlags } from "tsrs/ast"
import { AuthoringSyntaxError, lowerAuthoring } from "./authoring-sugar.ts"
import type { ParseReply } from "./authoring-parser.ts"

const { ready, port }: { ready: Int32Array; port: MessagePort } = workerData
let api: API | undefined

async function parse(file: string, text: string, lower: boolean): Promise<ParseReply> {
  // Load the compiler inside the request so startup errors wake the caller.
  api ??= new (await import("tsrs/async")).API()
  const lease = await api.createSourceFile(resolve(file), text)
  try {
    const source = lease.sourceFile
    const lowered = lower ? lowerAuthoring(source, text) : undefined
    if (lowered && source.flags & NodeFlags.ThisNodeOrAnySubNodesHasError) {
      const result = await api.transpileModule(text, { fileName: file, reportDiagnostics: true })
      throw new AuthoringSyntaxError(source, result.diagnostics?.[0]?.text ?? "Invalid TypeScript syntax")
    }
    const imports = source.imports.filter(node => isStringLiteral(node) || isNoSubstitutionTemplateLiteral(node))
      .sort((a, b) => a.pos - b.pos).map(node => node.text)
    return { imports, lowered }
  } finally {
    await lease.dispose()
  }
}

parentPort!.on("message", async ({ file, text, lower }: { file: string; text: string; lower: boolean }) => {
  let reply: ParseReply
  try {
    reply = await parse(file, text, lower)
  } catch (error) {
    reply = error instanceof AuthoringSyntaxError ? { diagnostic: error.diagnostic } : { error: String(error) }
  }
  try {
    port.postMessage(reply)
  } finally {
    Atomics.store(ready, 0, 1)
    Atomics.notify(ready, 0)
  }
})
