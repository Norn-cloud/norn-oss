import { expect, test } from "bun:test"
import { readFileSync } from "node:fs"
import { resolve } from "node:path"
import { hostBindings } from "../scripts/binding-admission.ts"

const studio = resolve(import.meta.dir, "..")
const read = (file: string) => readFileSync(resolve(studio, file), "utf8")

test("every t() key in the generated work and view contracts has an Arabic message", () => {
  const catalog = read("scripts/exact-strings.ts")
  const known = new Set([...catalog.matchAll(/^ {2}"((?:[^"\\]|\\.)*)": "((?:[^"\\]|\\.)+)",$/gm)].map(match => match[1]!))
  const used = ["work.contract", "record-surface.contract", "activity.contract", "view-chart.contract", "views.contract"]
    .flatMap(file => [...read("exact/" + file).matchAll(/\bt\("((?:[^"\\]|\\.)*)"\)/g)].map(match => file + ": " + match[1]!))
  expect(used.length).toBeGreaterThan(300)
  expect(used.filter(entry => !known.has(entry.slice(entry.indexOf(": ") + 2)))).toEqual([])
})

test("every source the work and record contracts call is an admitted host binding", () => {
  const admitted = new Set(hostBindings.map(binding => binding.name))
  const called = ["work.contract", "record-surface.contract", "activity.contract", "views.contract", "view-chart.contract"].flatMap(file =>
    [...read("exact/" + file).matchAll(/^ {2}resource \w+ = (\w+)\(|\bsend \w+ = (\w+)\(/gm)].map(match => match[1] ?? match[2]!))
    .filter(name => name !== "exactPage" && name !== "exactViewport")
  expect(called).toContain("workQueue")
  expect(called.filter(name => !admitted.has(name))).toEqual([])
})
