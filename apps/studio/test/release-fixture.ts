import { chmodSync, mkdirSync, writeFileSync } from "node:fs"
import { dirname, join } from "node:path"
import { fileHash, solverFiles } from "../scripts/operations-files.ts"

export async function writeReleaseManifest(root: string, pages: readonly unknown[]) {
  const hashes: Record<string, string> = {}
  for await (const name of new Bun.Glob("**/*").scan({ cwd: root, onlyFiles: true })) {
    if (name !== "release.json") hashes[name] = await fileHash(join(root, name))
  }
  writeFileSync(join(root, "release.json"), JSON.stringify({
    version: 1,
    platform: process.platform,
    arch: process.arch,
    interface: "a".repeat(64),
    pages,
    hashes,
  }, null, 2) + "\n")
}

function writeReleaseFile(root: string, file: string, content: string, mode?: number) {
  const full = join(root, file)
  mkdirSync(dirname(full), { recursive: true })
  writeFileSync(full, content)
  if (mode !== undefined) chmodSync(full, mode)
}

export function writeWebRelease(root: string) {
  writeReleaseFile(root, "bin/norn", "native", 0o755)
  writeReleaseFile(root, "work.js", "")
  for (const file of Object.values(solverFiles)) writeReleaseFile(root, file, "")
  writeReleaseFile(root, "web/index.html", "")
  writeReleaseFile(root, "web/routes.json", JSON.stringify({ base: "/work/", origin: "https://studio.example.com" }))
}
