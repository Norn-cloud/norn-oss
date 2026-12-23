import { readdirSync, readFileSync } from "node:fs"
import { join, relative, resolve } from "node:path"
import { resolveBase } from "./check-ui-lint.ts"
import { readContracts, type OldScreen } from "./check-shapes.ts"
import { pageDepartures } from "./departures.ts"
import declared, { screens, type Declaration } from "./overrides.ts"

export type Written = Readonly<Record<string, OldScreen>>

export function mountedScreens(source: string, root = "App"): string[] {
  const found = new Set<string>()
  let inside = false
  for (const line of source.split("\n")) {
    if (/^\S/.test(line)) inside = new RegExp(`^component ${root}\\b`).test(line)
    else if (inside) {
      const name = /^\s+([A-Z]\w+)\(/.exec(line)?.[1]
      if (name) found.add(name)
    }
  }
  return [...found]
}

export function writtenPages(files: Readonly<Record<string, string>>): string[] {
  return Object.entries(files).flatMap(([file, code]) => pageDepartures(file, code, "").found.filter(item => item.place === "screen").map(item => item.screen))
}

export function screenErrors(mounted: readonly string[], pages: readonly string[], declarations: readonly Declaration[], written: Written, base?: Written, today = ""): string[] {
  const custom = declarations.filter(item => item.kind === "custom"), names = Object.keys(written)
  const business = [...custom.filter(item => !item.tool).map(item => item.screen), ...pages]
  return [
    ...mounted.filter(name => !Object.hasOwn(screens, name) && !custom.some(item => item.screen === name))
      .map(name => `${name} is a hand-written screen; generate it from the model`),
    ...custom.filter(item => !mounted.includes(item.screen)).map(item => `${item.screen} is no longer shown; remove it from overrides.ts`),
    ...business.filter(name => !names.includes(name)).map(name => `${name} is a hand-written business screen; generate it from the model`),
    ...names.filter(name => !business.includes(name)).map(name => `${name} is no longer hand-written; remove it from ui-shapes.json`),
    ...Object.entries(written).flatMap(([name, { owner, until }]) => !owner || !/^\d{4}-\d{2}-\d{2}$/.test(until) ? [`${name} needs an owner and a date`]
      : until < today ? [`${name} was due on ${until}; ${owner} must replace it with a generated screen`] : []),
    ...base ? names.flatMap(name => !base[name] ? [`${name} was added to the list of hand-written screens`]
      : written[name]!.until > base[name].until ? [`${name} was given more time`] : []) : [],
  ]
}

export function packPages(root: string): Record<string, string> {
  const packs = join(root, "packs")
  return Object.fromEntries(readdirSync(packs, { recursive: true, encoding: "utf8" }).filter(file => /(?:^|\/)exact\/[^/]+\.screen\.ts$/.test(file) && !file.includes("node_modules"))
    .sort().map(file => [join("packs", file), readFileSync(join(packs, file), "utf8")]))
}

if (import.meta.main) {
  const root = resolve(import.meta.dir, ".."), path = join(root, "ui-shapes.json"), at = process.argv.indexOf("--base")
  const git = (command: string[]) => Bun.spawnSync(["git", ...command], { cwd: root, stdout: "pipe", stderr: "pipe" })
  const top = git(["rev-parse", "--show-toplevel"]).stdout.toString().trim()
  const prior = git(["show", `${resolveBase(root, at < 0 ? undefined : process.argv[at + 1])}:${relative(top, path)}`])
  const base = prior.exitCode === 0 ? (JSON.parse(prior.stdout.toString()) as { written?: Written }).written : undefined
  const written = (JSON.parse(readFileSync(path, "utf8")) as { written: Written }).written
  const errors = screenErrors(mountedScreens(readContracts(root)["app.contract"]!), writtenPages(packPages(root)), declared, written, base, new Date().toISOString().slice(0, 10))
  if (errors.length) {
    for (const error of errors) console.error(error)
    process.exit(1)
  }
  console.log(`screens: ${Object.keys(written).length} business screens still written by hand`)
}
