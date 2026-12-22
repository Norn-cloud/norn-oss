import { readdirSync, readFileSync, writeFileSync } from "node:fs"
import { join, relative, resolve } from "node:path"
import { resolveBase } from "./check-ui-lint.ts"

export const families = ["choice", "table", "graph", "file", "history"] as const
export type Family = typeof families[number]
export type ShapeList = Record<Family, string[]>
export type ShapeBudget = { parts: ShapeList; existing: ShapeList }
export type OwnShape = { family: Family; component: string; file: string; line: number }

const drawn: Record<Family, { markup?: RegExp; name?: RegExp }> = {
  choice: { markup: /role=\(?"(?:tablist|radiogroup)"|class=(?:Segment|Weave)Track\b/ },
  table: { markup: /role=\(?"(?:table|grid|treegrid)"/, name: /(?:Table|TableEntry|Grid|Sheet|Matrix\w*)$/ },
  graph: { markup: /^\s+svg(?:\s|$)/, name: /(?:Graph|Diagram|OntologyMap)$/ },
  file: { markup: /^\s+(?:video|audio|iframe|embed)(?:\s|$)/, name: /(?:Viewer|EvidenceMap)$/ },
  history: { name: /(?:History|HistoryTimeline|TimelineStep|Versions|Revisions)$/ },
}

export function ownShapes(files: Readonly<Record<string, string>>, parts: ShapeList): OwnShape[] {
  const found: OwnShape[] = []
  for (const [file, source] of Object.entries(files)) {
    const blocks: { component: string; line: number; body: string[] }[] = []
    let open = false
    for (const [index, text] of source.split("\n").entries()) {
      if (/^\S/.test(text)) {
        const component = /^component (\w+)/.exec(text)?.[1]
        open = !!component
        if (component) blocks.push({ component, line: index + 1, body: [] })
      } else if (open) blocks.at(-1)!.body.push(text)
    }
    for (const { component, line, body } of blocks) for (const family of families) {
      if (parts[family].includes(component)) continue
      const { markup, name } = drawn[family]
      const at = markup ? body.findIndex(text => markup.test(text)) : -1
      const wraps = parts[family].some(part => body.some(text => new RegExp(`^\\s+${part}\\(`).test(text)))
      if (at >= 0 || name?.test(component) && !wraps) found.push({ family, component, file, line: line + at + 1 })
    }
  }
  return found
}

export function handMadeOptions(files: Readonly<Record<string, string>>): string[] {
  return Object.entries(files).flatMap(([file, source]) => source.split("\n").flatMap((text, index) =>
    (file.endsWith(".contract") ? /\bOptions\([^)]*\bpills=/ : /\bpills:\s*(?:true|false)\b/).test(text) ? [`${file}:${index + 1}`] : []))
}

export function shapeErrors(found: readonly OwnShape[], budget: ShapeBudget, base?: ShapeBudget): string[] {
  const errors: string[] = []
  for (const family of families) {
    const current = found.filter(item => item.family === family), listed = budget.existing[family]
    for (const item of current) if (!listed.includes(item.component))
      errors.push(`${item.file}:${item.line}: ${item.component} draws its own ${family}; use ${budget.parts[family].join(" or ")}`)
    for (const name of listed) if (!current.some(item => item.component === name))
      errors.push(`${name} no longer draws its own ${family}; remove it from ui-shapes.json`)
    if (new Set(listed).size !== listed.length) errors.push(`${family}: duplicate entry in ui-shapes.json`)
    if (!base) continue
    for (const name of listed) if (!base.existing[family].includes(name)) errors.push(`${family}: ${name} was added to the list of old screens`)
    if (budget.parts[family].length > base.parts[family].length) errors.push(`${family}: a second part was added; extend the existing one`)
  }
  return errors
}

export function readContracts(root: string, ends = ".contract") {
  const dir = join(root, "exact")
  return Object.fromEntries(readdirSync(dir).filter(file => file.endsWith(ends)).sort().map(file => [file, readFileSync(join(dir, file), "utf8")]))
}

if (import.meta.main) {
  const root = resolve(import.meta.dir, ".."), path = join(root, "ui-shapes.json"), args = process.argv.slice(2)
  const git = (command: string[]) => {
    const result = Bun.spawnSync(["git", ...command], { cwd: root, stdout: "pipe", stderr: "pipe" })
    return result.exitCode === 0 ? result.stdout.toString() : undefined
  }
  const budget = JSON.parse(readFileSync(path, "utf8")) as ShapeBudget
  const contracts = readContracts(root), found = ownShapes(contracts, budget.parts)
  const at = args.indexOf("--base"), base = resolveBase(root, at < 0 ? undefined : args[at + 1])
  const prior = git(["show", `${base}:${relative(git(["rev-parse", "--show-toplevel"])!.trim(), path)}`])
  if (args.includes("--write")) {
    const kept = (family: Family) => [...new Set(found.filter(item => item.family === family).map(item => item.component))]
      .filter(name => !prior || budget.existing[family].includes(name)).sort()
    budget.existing = Object.fromEntries(families.map(family => [family, kept(family)])) as ShapeList
    writeFileSync(path, JSON.stringify(budget, null, 2) + "\n")
  }
  const options = handMadeOptions({ ...contracts, ...readContracts(root, ".ts") }).filter(place => !place.startsWith("cardinality.ts"))
  const errors = [...shapeErrors(found, budget, prior ? JSON.parse(prior) as ShapeBudget : undefined),
    ...options.map(place => `${place}: a choice list must come from declaredOptions, fixedOptions or collectionOptions`)]
  if (errors.length) {
    for (const error of errors) console.error(error)
    process.exit(1)
  }
  console.log(`shapes: ${families.map(family => `${budget.existing[family].length} old ${family}`).join(", ")}; ${found.length} left`)
  if (args.includes("--report")) for (const item of found) console.log(`${item.family}\t${item.component}\t${item.file}:${item.line}`)
}
