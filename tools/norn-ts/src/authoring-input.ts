import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { dirname, join, relative, resolve, sep } from "node:path"
import ts from "typescript"
import { AuthoringSyntaxError, expandAuthoring, type ExpandedSource } from "./authoring-sugar.ts"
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

const pathKey = (root: string | undefined, file: string) => relative(root ?? process.cwd(), file).split(sep).join("/")
const maxBytes = 32 * 1024 * 1024
const maxFileBytes = 4 * 1024 * 1024
const maxFiles = 1024

function regularFile(path: string) {
  try {
    const stat = lstatSync(path)
    return stat.isFile() ? stat : undefined
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code !== "ENOENT" && (error as NodeJS.ErrnoException).code !== "ENOTDIR") throw error
    return undefined
  }
}

/** Stage just the import graph for the native frontend, retaining its original path layout and provenance. */
export function prepareAuthoringInput<T extends Input>(input: T): Expansion<T> {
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
    let expanded: ExpandedSource | undefined
    try {
      if (/\.tsx?$/.test(file) && !file.endsWith(".d.ts")) expanded = expandAuthoring(file, text)
    } catch (error) {
      if (!(error instanceof AuthoringSyntaxError)) throw error
      return { ok: false, file: pathKey(input.root, file), diagnostic: error.diagnostic }
    }
    contents.set(file, expanded?.text ?? text)
    if (expanded) positions.set(pathKey(input.root, file), expanded)
    if (!/\.tsx?$/.test(file)) continue
    for (const { fileName } of ts.preProcessFile(text, true).importedFiles) {
      if (!fileName.startsWith("./") && !fileName.startsWith("../")) continue
      const base = resolve(dirname(file), fileName)
      const next = [base, ...[".ts", ".tsx", ".d.ts", ".json"].map((suffix) => base + suffix), join(base, "index.ts")]
        .find((path) => /\.(?:tsx?|json)$/.test(path) && (seen.has(path) || regularFile(path)))
      if (next && !seen.has(next)) { seen.add(next); queue.push(next) }
    }
  }
  if (!positions.size) return { ok: true, input, positions, close() {} }
  if (bytes > maxBytes || queue.length > maxFiles || queue.some((path) => !contents.has(path))) {
    throw new Error("Cannot lower authoring shorthand within the source closure limits")
  }

  const dir = mkdtempSync(join(tmpdir(), "norn-authoring-syntax-"))
  const close = () => rmSync(dir, { recursive: true, force: true })
  const mirror = (path: string) => join(dir, relative(sep, resolve(path)))
  try {
    for (const [file, text] of contents) {
      const copy = mirror(file)
      mkdirSync(dirname(copy), { recursive: true, mode: 0o700 })
      writeFileSync(copy, text, { mode: 0o600 })
    }
    return {
      ok: true,
      input: {
        ...input,
        target: mirror(target),
        root: mirror(input.root ?? process.cwd()),
        ...(input.modules && { modules: input.modules.map((mod, index) => ({ ...mod, path: mirror(roots[index]!) })) }),
      },
      positions,
      close,
    }
  } catch (error) {
    close()
    throw error
  }
}
