import { createHash } from "node:crypto"
import { mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs"
import { dirname, join, resolve } from "node:path"

export type PackSource = { repository: string; commit: string; files: Record<string, string> }
const root = resolve(import.meta.dir, ".."), pins = join(root, "pack-sources.json")
const sha = (bytes: Uint8Array) => createHash("sha256").update(bytes).digest("hex")

export const readSources = (): Record<string, PackSource> => JSON.parse(readFileSync(pins, "utf8"))

export function packFiles(id: string, packs = join(root, "packs")): Record<string, string> {
  const dir = join(packs, id)
  return Object.fromEntries(readdirSync(dir, { recursive: true, withFileTypes: true }).filter(entry => !entry.isDirectory())
    .map(entry => join(entry.parentPath, entry.name)).sort().map(path => [path.slice(dir.length + 1), sha(readFileSync(path))]))
}

function git(checkout: string, ...args: string[]) {
  const run = Bun.spawnSync(["git", "-C", checkout, ...args])
  if (run.exitCode !== 0) throw Error(run.stderr.toString().trim())
  return run.stdout
}

export function syncPack(id: string, checkout: string, ref: string, packs = join(root, "packs")): Record<string, string> {
  const paths = git(checkout, "ls-tree", "-r", "--name-only", ref, "packs/" + id + "/").toString().trim().split("\n").filter(Boolean)
  if (!paths.length) throw Error("No pack named " + id + " at " + ref)
  rmSync(join(packs, id), { recursive: true, force: true })
  for (const path of paths) {
    const target = join(packs, path.slice("packs/".length))
    mkdirSync(dirname(target), { recursive: true })
    writeFileSync(target, git(checkout, "show", ref + ":" + path))
  }
  return packFiles(id, packs)
}

if (import.meta.main) {
  const [checkout, ref = "HEAD"] = process.argv.slice(2)
  if (!checkout) throw Error("Usage: bun scripts/sync-packs.ts <pack repository checkout> [ref]")
  const commit = git(checkout, "rev-parse", ref + "^{commit}").toString().trim()
  const synced = Object.entries(readSources()).map(([id, source]) => [id, { repository: source.repository, commit, files: syncPack(id, checkout, commit) }])
  writeFileSync(pins, JSON.stringify(Object.fromEntries(synced), null, 2) + "\n")
}
