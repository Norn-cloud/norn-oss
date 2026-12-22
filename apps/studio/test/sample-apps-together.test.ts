import { expect, test } from "bun:test"
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { nativeCli } from "../scripts/native-cli.ts"

const packs = resolve(import.meta.dir, "../packs")
const sources = readdirSync(packs).flatMap(pack => readdirSync(join(packs, pack, "src")).filter(file => file.endsWith(".norn.ts"))
  .map(file => ({ file, text: readFileSync(join(packs, pack, "src", file), "utf8") })))

function together(files: readonly { file: string; text: string }[]) {
  const dir = mkdtempSync(join(tmpdir(), "norn-apps-"))
  try {
    for (const { file, text } of files) writeFileSync(join(dir, file), text, { flag: "wx" })
    writeFileSync(join(dir, "workspace.norn.ts"), ["import { Norn } from \"@norn/authoring/v2\"", ...files.flatMap(({ file, text }) =>
      [...text.matchAll(/^export const (\w+) = Norn\.(?:domain|lexicon)\(/gm)].map(([, name]) => `import { ${name} } from "./${file}"`)), ""].join("\n"))
    const run = Bun.spawnSync([nativeCli(), "compile", dir, "--org", "local", "--env", "dev"], { cwd: dir, timeout: 30_000 })
    return { ok: run.exitCode === 0, output: run.stdout.toString() + run.stderr.toString() }
  } finally { rmSync(dir, { recursive: true, force: true }) }
}

test("every sample app installs together in one draft", () => {
  expect(sources.filter(item => /= Norn\.domain\(/.test(item.text)).length).toBe(readdirSync(packs).length)
  const result = together(sources)
  expect(result.ok ? "" : result.output.slice(0, 1200)).toBe("")
  const types = (JSON.parse(result.output) as { artifactId: string }[]).map(item => item.artifactId)
  expect(new Set(types).size).toBe(types.length)
}, 60_000)

test("two apps that declare the same name are refused", () => {
  const result = together(sources.map(item => ({ ...item, text: item.text.replace(/\b(?:treasury|receivables)Labels\b/g, "arabicLabels") })))
  expect([result.ok, result.output.includes("NORN-V2-NAME"), result.output.includes("arabicLabels")]).toEqual([false, true, true])
}, 60_000)
