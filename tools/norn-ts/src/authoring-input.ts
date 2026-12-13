import { currentProcess } from "./runtime-process.ts"
import { Result } from "effect"
import { ValidationError } from "./validation.ts"
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "./file-system.ts"
import { tmpdir } from "node:os"
import { dirname, join, relative, resolve, sep } from "node:path"
import { parseAuthoring } from "./authoring-parser.ts"
import { mapExpansion, type ExpandedSource } from "./authoring-sugar.ts"
import type { Diagnostic } from "./native-compiler.ts"

interface Input {
  readonly target: string
  readonly root?: string
  readonly sourcePath?: string
  readonly modules?: ReadonlyArray<{ readonly path: string; readonly sourcePath?: string }>
}

type Expansion<T extends Input> =
  | { readonly ok: true; readonly input: T; readonly positions: ReadonlyMap<string, ExpandedSource>; close(): void }
  | { readonly ok: false; readonly file: string; readonly diagnostic: Diagnostic }

const pathKey = (root: string | undefined, file: string) => relative(root ?? currentProcess().cwd(), file).split(sep).join("/")
const maxBytes = 32 * 1024 * 1024
const maxFileBytes = 4 * 1024 * 1024
const maxFiles = 1024

function regularFile(path: string) {
  return Result.getOrThrowWith(Result.gen(function* () {
    const valueResult = Result.try(() => {
      const stat = lstatSync(path)
      return stat.isFile() ? stat : undefined
    })
    if (Result.isSuccess(valueResult)) return valueResult.success
    const error = valueResult.failure
    if ((error as NodeJS.ErrnoException).code !== "ENOENT" && (error as NodeJS.ErrnoException).code !== "ENOTDIR") return yield* Result.fail(error)
    return undefined
  }), error => error)
}

/** Stage just the import graph for the native frontend, retaining its original path layout and provenance. */
export function prepareAuthoringInput<T extends Input>(input: T): Expansion<T> {
  return Result.getOrThrowWith(Result.gen(function* () {
    const target = resolve(input.target)
    const targetIsDirectory = lstatSync(target, { throwIfNoEntry: false })?.isDirectory() === true
    const roots = input.modules?.map((mod) => resolve(target, mod.path)) ?? (targetIsDirectory
      ? readdirSync(target).filter((name) => /(?<!\.d)\.tsx?$/.test(name)).map((name) => join(target, name))
      : [target])
    const contents = new Map<string, string>()
    const positions = new Map<string, ExpandedSource>()
    const queue = [...roots]
    const seen = new Set(queue)
    let bytes = 0
    for (const file of queue) {
      const stat = regularFile(file)
      if (!stat) continue
      bytes += stat.size
      if (stat.size > maxFileBytes || bytes > maxBytes || queue.length > maxFiles) break
      const text = readFileSync(file, "utf8")
      const parsed = /\.tsx?$/.test(file) ? parseAuthoring(file, text) : undefined
      if (parsed && "diagnostic" in parsed) {
        return { ok: false, file: pathKey(input.root, file), diagnostic: parsed.diagnostic }
      }
      const expanded = parsed?.lowered && mapExpansion(text, parsed.lowered)
      contents.set(file, expanded?.text ?? text)
      if (expanded) positions.set(pathKey(input.root, file), expanded)
      for (const fileName of parsed?.imports ?? []) {
        if (!fileName.startsWith("./") && !fileName.startsWith("../")) continue
        const base = resolve(dirname(file), fileName)
        const next = [base, ...[".ts", ".tsx", ".d.ts", ".json"].map((suffix) => base + suffix), join(base, "index.ts")]
          .find((path) => /\.(?:tsx?|json)$/.test(path) && (seen.has(path) || regularFile(path)))
        if (next && !seen.has(next)) { seen.add(next); queue.push(next) }
      }
    }
    if (!positions.size) return { ok: true, input, positions, close() {} }
    if (bytes > maxBytes || queue.length > maxFiles || queue.some((path) => !contents.has(path))) {
      return yield* Result.fail(new ValidationError("Cannot lower authoring shorthand within the source closure limits"))
    }

    const dir = mkdtempSync(join(tmpdir(), "norn-authoring-syntax-"))
    const close = () => rmSync(dir, { recursive: true, force: true })
    const mirror = (path: string) => join(dir, relative(sep, resolve(path)))
    const valueResult = Result.try(() => {
      for (const [file, text] of contents) {
        const copy = mirror(file)
        mkdirSync(dirname(copy), { recursive: true, mode: 0o700 })
        writeFileSync(copy, text, { mode: 0o600 })
      }
      return {
        ok: true as const,
        input: {
          ...input,
          target: mirror(target),
          root: mirror(input.root ?? currentProcess().cwd()),
          ...(input.modules && { modules: input.modules.map((mod, index) => ({ ...mod, path: mirror(roots[index]!) })) }),
        },
        positions,
        close,
      }
    })
    if (Result.isSuccess(valueResult)) return valueResult.success
    const error = valueResult.failure
    close()
    return yield* Result.fail(error)
  }), error => error)
}
