import { afterAll, expect, test } from "bun:test"
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { packFiles, readSources, syncPack } from "../scripts/sync-packs.ts"

const dir = mkdtempSync(join(tmpdir(), "pack-sources-"))
afterAll(() => rmSync(dir, { recursive: true, force: true }))

test("every pack Studio copies is byte for byte the pack it was taken from", () => {
  const sources = Object.entries(readSources())
  expect(sources.map(([id]) => id)).toEqual(["app-planning"])
  for (const [id, source] of sources) {
    expect(source.commit).toMatch(/^[a-f0-9]{40}$/)
    expect(packFiles(id)).toEqual(source.files)
  }
})

test("a sync replaces the copy with the committed pack and drops what the pack no longer has", () => {
  const repo = join(dir, "repo"), copy = join(dir, "copy")
  mkdirSync(join(repo, "packs/one/src"), { recursive: true })
  mkdirSync(join(copy, "one"), { recursive: true })
  writeFileSync(join(repo, "packs/one/src/a.ts"), "export const a = 1\n")
  writeFileSync(join(copy, "one/old.ts"), "old\n")
  const git = (...args: string[]) => expect(Bun.spawnSync(["git", "-C", repo, "-c", "user.name=t", "-c", "user.email=t@example.com", ...args]).exitCode).toBe(0)
  git("init", "-q"); git("add", "."); git("commit", "-qm", "one")
  writeFileSync(join(repo, "packs/one/src/a.ts"), "export const a = 2\n")
  const files = syncPack("one", repo, "HEAD", copy)
  expect(Object.keys(files)).toEqual(["src/a.ts"])
  expect(files).toEqual(packFiles("one", copy))
  writeFileSync(join(copy, "one/src/a.ts"), "export const a = 3\n")
  expect(packFiles("one", copy)).not.toEqual(files)
  expect(() => syncPack("two", repo, "HEAD", copy)).toThrow("No pack named two")
})
