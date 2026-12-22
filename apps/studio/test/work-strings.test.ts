import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { resolve } from "node:path"

const studio = resolve(import.meta.dir, "..")
const read = (file: string) => readFileSync(resolve(studio, file), "utf8")

test("every t() key in the generated work and view contracts has an Arabic message", () => {
  const catalog = read("scripts/exact-strings.ts") + read("scripts/strings-work.ts")
  const known = new Set([...catalog.matchAll(/^ {2}"((?:[^"\\]|\\.)*)": "((?:[^"\\]|\\.)+)",$/gm)].map(match => match[1]!))
  const used = ["work.contract", "record-surface.contract", "view-chart.contract", "views.contract"]
    .flatMap(file => [...read("exact/" + file).matchAll(/\bt\("((?:[^"\\]|\\.)*)"/g)].map(match => file + ": " + match[1]!))
  expect(used.length).toBeGreaterThan(300)
  expect(used.filter(entry => !known.has(entry.slice(entry.indexOf(": ") + 2)))).toEqual([])
})
