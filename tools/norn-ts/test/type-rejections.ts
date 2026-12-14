import { Effect } from "effect"
import { mkdtempSync, rmSync, writeFileSync } from "../src/file-system.ts"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"

const TSRS = resolve(import.meta.dir, "../node_modules/.bin/tsrs")
const DIAGNOSTIC = /^case-(\d+)\.ts\((\d+),\d+\): error (TS\d+)/

export interface Rejection {
  readonly name: string
  readonly source: string
}

export interface Rejected {
  readonly name: string
  readonly codes: ReadonlyArray<string>
  readonly misplaced: ReadonlyArray<string>
}

export const control: Rejection = { name: "the prelude alone compiles", source: "" }

export const typeErrors = (tsconfig: string, prelude: string, rejections: ReadonlyArray<Rejection>) =>
  Effect.acquireUseRelease(
    Effect.sync(() => mkdtempSync(join(tmpdir(), "norn-type-rejections-"))),
    dir => Effect.sync(() => {
      const files = rejections.map((_, index) => `case-${index}.ts`)
      rejections.forEach((rejection, index) => writeFileSync(join(dir, `case-${index}.ts`), `${prelude}\n${rejection.source}\n`))
      writeFileSync(join(dir, "tsconfig.json"), JSON.stringify({
        extends: tsconfig,
        compilerOptions: { types: [], plugins: [], noUnusedLocals: false, noUnusedParameters: false },
        include: [],
        files,
      }))
      const checked = Bun.spawnSync([TSRS, "-p", dir, "--noEmit", "--pretty", "false"], { cwd: dir })
      const lines = checked.stdout.toString().split("\n")
      const start = prelude.split("\n").length + 1
      return rejections.map((rejection, index): Rejected => {
        const found = lines.flatMap(line => {
          const match = DIAGNOSTIC.exec(line)
          return match && Number(match[1]) === index ? [{ line: Number(match[2]), code: match[3] ?? "", text: line }] : []
        })
        return {
          name: rejection.name,
          codes: found.filter(error => error.line >= start).map(error => error.code),
          misplaced: found.filter(error => error.line < start).map(error => error.text),
        }
      })
    }),
    dir => Effect.sync(() => rmSync(dir, { recursive: true, force: true })),
  )
