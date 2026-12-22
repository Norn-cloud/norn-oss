import { Effect } from "effect"
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "../src/file-system.ts"
import { tmpdir } from "node:os"
import { dirname, join, resolve } from "node:path"

const TSRS = resolve(import.meta.dir, "../node_modules/.bin/tsrs")
const NAME = /\b\w+_n\b/g

export const occurrences = (program: string) => Array.from(readFileSync(program, "utf8").matchAll(NAME), match => ({ name: match[0], end: match.index + match[0].length }))

export const misspellings = (tsconfig: string, program: string) => Effect.acquireUseRelease(
  Effect.sync(() => mkdtempSync(join(tmpdir(), "norn-type-rejections-"))),
  dir => Effect.sync(() => {
    const source = readFileSync(program, "utf8")
    const absolute = (text: string) => text.replaceAll(/from "(\.[^"]+)"/g, (_match, path: string) => `from ${JSON.stringify(join(dirname(program), path))}`)
    const programs = [source, ...occurrences(program).map(({ end }) => `${source.slice(0, end)}x${source.slice(end)}`)]
    const files = programs.map((text, index) => {
      writeFileSync(join(dir, `case-${index}.ts`), absolute(text))
      return `case-${index}.ts`
    })
    writeFileSync(join(dir, "tsconfig.json"), JSON.stringify({ extends: tsconfig, compilerOptions: { typeRoots: [resolve(import.meta.dir, "../node_modules/@types")], types: ["bun"], plugins: [], noUnusedLocals: false, noUnusedParameters: false }, include: [], files }))
    const output = Bun.spawnSync([TSRS, "-p", dir, "--noEmit", "--pretty", "false"], { cwd: dir }).stdout.toString()
    const refused = new Set(Array.from(output.matchAll(/^case-(\d+)\.ts\(/gm), match => Number(match[1])))
    return { control: !refused.has(0) && !/^(?!case-|\s)/m.test(output.trim()), refused: (index: number) => refused.has(index + 1), output }
  }),
  dir => Effect.sync(() => rmSync(dir, { recursive: true, force: true })),
)
