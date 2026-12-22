import { expect, test } from "bun:test"
import { existsSync, readFileSync } from "node:fs"
import { join } from "node:path"

const dir = join(import.meta.dir, "../exact")

test("every module the app imports is copied into its build", () => {
  const list = readFileSync(join(import.meta.dir, "../scripts/exact-studio.sh"), "utf8").split("\n").find(line => line.startsWith("' \"$mode\" \"$source_dir\" "))
  const staged = new Set(list?.split(" ").filter(name => name.endsWith(".ts")))
  expect(staged.size).toBeGreaterThan(0)
  const seen = new Set<string>(), queue = ["app.ts"]
  for (let file = queue.pop(); file; file = queue.pop()) {
    if (seen.has(file) || !existsSync(join(dir, file))) continue
    seen.add(file)
    for (const found of readFileSync(join(dir, file), "utf8").matchAll(/(?:from|import)\s*\(?"\.\/([\w.-]+\.ts)"/g)) queue.push(found[1]!)
  }
  expect([...seen].filter(file => !staged.has(file))).toEqual([])
})
