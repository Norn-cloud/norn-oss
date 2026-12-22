import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import "./native-compile.ts"

const studioRoot = resolve(import.meta.dir, "..")

export function packWorkspace() {
  const base = mkdtempSync(join(tmpdir(), "pack-workspace-"))
  const root = join(base, "project"), dir = join(root, "definitions")
  mkdirSync(dir, { recursive: true })
  cpSync(join(studioRoot, "norn.json"), join(root, "norn.json"))
  cpSync(join(studioRoot, "packs"), join(root, "packs"), { recursive: true })
  cpSync(resolve(studioRoot, "../../packs/studio-ui"), join(dir, "studio-ui"), { recursive: true })
  const file = join(root, "packs/app-cash-count/src/cash-desk.norn.ts")
  const source = readFileSync(file, "utf8")
  return { dir, source, write: (next: string) => writeFileSync(file, next), close: () => rmSync(base, { recursive: true, force: true }) }
}
