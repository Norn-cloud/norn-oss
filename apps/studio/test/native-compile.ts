import { cpSync, existsSync, mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { homedir, tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { nativeCli } from "../scripts/native-cli.ts"

const pinned = join(homedir(), ".cache/norn-tools/cli-b60067dbcc")
if (existsSync(join(pinned, "norn")) || !Bun.which("norn", { PATH: process.env.PATH ?? "" }))
  process.env.PATH = pinned + ":" + (process.env.PATH ?? "")

export const rebuildFixture = resolve(import.meta.dir, "../../../fixtures/examples/studio-rebuild")

export function compileSource(source: string) {
  const dir = mkdtempSync(join(tmpdir(), "norn-native-"))
  try {
    cpSync(rebuildFixture, dir, { recursive: true })
    writeFileSync(join(dir, "src/model.ts"), source)
    const result = Bun.spawnSync([nativeCli(), "compile", dir], { cwd: dir, timeout: 30_000 })
    if (result.exitCode !== 0) throw Error(result.stderr.toString() || result.stdout.toString())
    return JSON.parse(result.stdout.toString()) as { artifactId: string; payload: Record<string, unknown> }[]
  } finally { rmSync(dir, { recursive: true, force: true }) }
}
