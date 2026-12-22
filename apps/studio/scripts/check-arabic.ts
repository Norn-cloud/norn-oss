import { existsSync, readdirSync, readFileSync } from "node:fs"
import { join, resolve } from "node:path"
import { appletSpec, missingLabels } from "../exact/generated-model.ts"
import { nativeCli } from "./native-cli.ts"

const studio = resolve(import.meta.dir, "..")

export function modelSources(root = studio) {
  const packs = readdirSync(join(root, "packs"), { withFileTypes: true }).filter(entry => entry.isDirectory() && existsSync(join(root, "packs", entry.name, "src"))).map(entry => entry.name).sort()
  return [...packs.flatMap(pack => readdirSync(join(root, "packs", pack, "src")).filter(file => file.endsWith(".norn.ts")).sort().map(file => ({ file: `packs/${pack}/src/${file}`, applet: `packs/${pack}/applet.json` }))),
    { file: "demo/supply.norn.ts", applet: "" }]
}

export function missingModelLabels(locale = "ar", root = studio): string[] {
  return modelSources(root).flatMap(({ file, applet }) => {
    const run = Bun.spawnSync([nativeCli(), "compile", "--no-cache", join(root, file), "--org", "local", "--env", "dev"], { cwd: root, timeout: 60_000 })
    if (run.exitCode !== 0) throw Error(file + ": " + (run.stderr.toString() || run.stdout.toString()))
    const artifacts = JSON.parse(run.stdout.toString()) as unknown[]
    const spec = applet && existsSync(join(root, applet)) ? [appletSpec(JSON.parse(readFileSync(join(root, applet), "utf8")), artifacts)] : undefined
    return missingLabels(artifacts, locale, spec).map(({ key, english }) => `${file}\t${key}\t${english}`)
  })
}

if (import.meta.main) {
  const missing = missingModelLabels()
  if (missing.length) {
    console.error(missing.join("\n") + `\n${missing.length} labels have no Arabic. Add each to its pack's lexicon.`)
    process.exit(1)
  }
  console.log("Every model label has Arabic.")
}
