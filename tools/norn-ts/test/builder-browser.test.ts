import { test } from "bun:test"
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { dirname, join } from "node:path"

const IMPORT = /^\s*(?:import|export)\s[^"';]*?\bfrom\s+["']([^"']+)["']|^\s*import\s+["']([^"']+)["']|\bimport\(\s*["']([^"']+)["']/gm

function reached(entry: string, seen = new Set<string>()): Set<string> {
  if (seen.has(entry)) return seen
  seen.add(entry)
  for (const [, from, bare, dynamic] of readFileSync(entry, "utf8").matchAll(IMPORT)) {
    const target = from ?? bare ?? dynamic ?? ""
    if (target.startsWith(".")) reached(join(dirname(entry), target), seen)
    else seen.add(target)
  }
  return seen
}

test("the builder reaches no Node module", () => {
  const modules = [...reached(join(import.meta.dir, "../src/builder/index.ts"))]
  for (const module of modules) assert(!module.startsWith("node:") && module.endsWith(".ts"), module)
})
