import { expect, test } from "bun:test"
import { join } from "node:path"

test("packs that can share one company project never declare the same name", async () => {
  const owners = new Map<string,Set<string>>()
  const root = join(import.meta.dir,"../packs")
  for await (const file of new Bun.Glob("*/src/*.norn.ts").scan(root)) {
    for (const [,name] of (await Bun.file(join(root,file)).text()).matchAll(/^export const (\w+)/gm))
      owners.set(name!,(owners.get(name!) ?? new Set()).add(file.split("/")[0]!))
  }
  expect(owners.size).toBeGreaterThan(0)
  expect([...owners].filter(([,packs]) => packs.size > 1).map(([name,packs]) => [name,...packs])).toEqual([])
})
