import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join, resolve } from "node:path"
import { nativeCli } from "./native-cli.ts"

const packs = resolve(import.meta.dir, "../packs"), dir = mkdtempSync(join(tmpdir(), "norn-packs-"))
try {
  const imports: string[] = [], owners = new Map<string, string>()
  for (const pack of readdirSync(packs)) {
    const files = readdirSync(join(packs, pack, "src")).filter(file => file.endsWith(".norn.ts"))
    let domains = 0
    for (const file of files) {
      const text = readFileSync(join(packs, pack, "src", file), "utf8")
      if (owners.has(file)) throw Error(pack + " and " + owners.get(file) + " both have a source file named " + file + ". Rename one, so a company can install both.")
      owners.set(file, pack)
      for (const [, name, kind] of text.matchAll(/^export const (\w+) = Norn\.(domain|lexicon)\(/gm)) {
        imports.push(`import { ${name} } from "./${file}"`)
        if (kind === "domain") domains++
      }
      writeFileSync(join(dir, file), text)
    }
    if (!domains) throw Error(pack + " declares no domain.")
  }
  writeFileSync(join(dir, "workspace.norn.ts"), ["import { Norn } from \"@norn/authoring/v2\"", ...imports, ""].join("\n"))
  const run = Bun.spawnSync([nativeCli(), "compile", dir, "--org", "local", "--env", "dev"], { cwd: dir, timeout: 30_000 })
  if (run.exitCode !== 0) throw Error("The packs cannot be installed together.\n" + (run.stderr.toString() || run.stdout.toString()).slice(0, 2000))
  const ids = (JSON.parse(run.stdout.toString()) as { artifactId: string }[]).map(item => item.artifactId)
  const twice = ids.filter((id, index) => ids.indexOf(id) !== index)
  if (twice.length) throw Error("Two packs declare the same definition: " + twice.join(", "))
  console.log("All " + readdirSync(packs).length + " packs install together with " + ids.length + " definitions.")
} finally { rmSync(dir, { recursive: true, force: true }) }
