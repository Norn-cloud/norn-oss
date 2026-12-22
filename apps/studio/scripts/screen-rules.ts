import { existsSync, readFileSync } from "node:fs"
import { join } from "node:path"
import { hostBindings } from "./binding-admission.ts"
import { readContracts } from "./check-shapes.ts"
import { handBuiltSwitches } from "./switch-lint.ts"

type Files = Readonly<Record<string, string>>
type Line = { depth: number; text: string; at: number }

const frameParts = ["RailDock", "SpaceRail", "MobileBar", "MobileApplets"]
const sharedFiles = ["registry.contract", "shell.contract", "action.contract", "controls.contract"]
const openToRoots = [...sharedFiles, "app-account.contract", "app-ontology.contract", "app-ontology-model.contract"]
const signedInParts = ["WorkspaceFrame", "WorkSpace", "Designer", "Preferences"]
const ownership = ["routeOwner", "identity.owner", "identity.signedOut", "sessionNotice"]
const declaration = /^(?:component|fn|style|shape) (\w+)/gm

const linesOf = (source: string): Line[] => source.split("\n").flatMap((raw, index) =>
  raw.trim() ? [{ depth: raw.length - raw.trimStart().length, text: raw.trim(), at: index + 1 }] : [])
const names = (source: string) => [...source.matchAll(declaration)].map(match => match[1]!)
const imports = (source: string) => [...source.matchAll(/^use .* from "\.\/([\w-]+\.contract)"$/gm)].map(match => match[1]!)

function guardsOf(lines: readonly Line[], at: number) {
  const inside: string[] = [], past: string[] = []
  let depth = lines[at]!.depth, chained = false
  for (let index = at - 1; index >= 0 && depth > 0; index--) {
    const line = lines[index]!
    const branch = /^(?:else )?if (.+)$/.exec(line.text)?.[1]
    if (line.depth < depth) {
      depth = line.depth
      chained = line.text.startsWith("else")
      if (branch) inside.push(branch)
      const shown = /\bdisplay=\((.+?) \? "/.exec(line.text)?.[1]
      if (shown) inside.push(shown)
    } else if (line.depth === depth && chained) {
      if (branch) past.push(branch)
      if (!line.text.startsWith("else")) chained = false
    }
  }
  return { inside, past }
}

const derivations = (source: string) => new Map([...source.matchAll(/^  derive (\w+) = (.+)$/gm)].map(match => [match[1]!, match[2]!]))
const terms = (guard: string) => guard.split(" and ")

function holds(derived: ReadonlyMap<string, string>, guard: string, wanted: string): boolean {
  return !/ or /.test(guard.replace(/\([^()]*\)/g, "")) && terms(guard).some(term => term === wanted || (derived.has(term) && holds(derived, derived.get(term)!, wanted)))
}

function reach(source: string, start: string): Set<string> {
  const derived = derivations(source)
  const seen = new Set<string>(), open = [start]
  while (open.length) for (const [name] of open.pop()!.replace(/"(?:[^"\\]|\\.)*"/g, "").matchAll(/[A-Za-z_]\w*(?:\.\w+)*/g))
    if (!seen.has(name)) {
      seen.add(name)
      const next = derived.get(name)
      if (next) open.push(next)
    }
  return seen
}

export function sessionProblems(file: string, source: string): string[] {
  const lines = linesOf(source), problems: string[] = []
  const painted = reach(source, "painted"), derived = derivations(source)
  for (const name of ownership) if (!painted.has(name)) problems.push(`${file}: painted must depend on ${name}, so one person's page never shows for the next`)
  for (const [index, line] of lines.entries()) {
    const part = /^(\w+)\(/.exec(line.text)?.[1]
    if (/^(?:else )?if pending\(identity\)/.test(line.text)) problems.push(`${file}:${line.at}: the shell must keep its page while identity is asked again`)
    if (!part || !signedInParts.includes(part)) continue
    const { inside, past } = guardsOf(lines, index)
    if (!inside.some(guard => holds(derived, guard, "painted")) && !past.some(guard => terms(guard).includes("!painted")))
      problems.push(`${file}:${line.at}: ${part} must be behind painted`)
  }
  return problems
}

export function frameProblems(files: Files): string[] {
  const problems: string[] = [], shared = new Map(sharedFiles.flatMap(file => names(files[file] ?? "").map(name => [name, file] as const)))
  for (const [file, source] of Object.entries(files)) {
    if (file !== "registry.contract") for (const part of frameParts)
      if (new RegExp(`\\b${part}\\(`).test(source)) problems.push(`${file}: ${part} belongs to WorkspaceFrame`)
    const frames = source.match(/^\s+WorkspaceFrame\(/gm)?.length ?? 0
    if (frames > 1) problems.push(`${file}: a workspace renders one WorkspaceFrame, not ${frames}`)
    for (const name of names(source)) if (shared.has(name) && shared.get(name) !== file) problems.push(`${file}: ${name} already exists in ${shared.get(name)}`)
  }
  return problems
}

export function sourceProblems(files: Files, admitted: ReadonlySet<string>): string[] {
  return Object.entries(files).flatMap(([file, source]) => {
    const local = new Set(names(source))
    return linesOf(source).flatMap(line => {
      const called = /^(?:resource|send) \w+ = (\w+)\(/.exec(line.text)?.[1]
      return called && !/^exact[A-Z]/.test(called) && !local.has(called) && !admitted.has(called) ? [`${file}:${line.at}: ${called} is not an admitted host binding`] : []
    })
  })
}

export function navigationProblems(registry: string, editor: string): string[] {
  const term = /^fn navTerm\(.*$/m.exec(registry)?.[0] ?? ""
  const shown = [...term.matchAll(/raw == "([^"]+)" \? t\("([^"]+)"\)/g)]
  const named = new Set(shown.map(match => match[1]))
  return [...shown.filter(match => match[1] !== match[2]).map(match => `navTerm shows ${match[2]} for ${match[1]}`),
    ...[...editor.matchAll(/\btool\("\w+","([^"]+)"/g)].filter(match => !named.has(match[1]!)).map(match => `navTerm has no translation for the ${match[1]} page`)]
}

function unstagedModules(studio: string): string[] {
  const list = readFileSync(join(studio, "scripts/exact-studio.sh"), "utf8").split("\n").find(line => line.startsWith("' \"$mode\" \"$source_dir\" "))
  const staged = new Set(list?.split(" ").filter(name => name.endsWith(".ts"))), seen = new Set<string>(), queue = ["app.ts"]
  if (!staged.size) return ["scripts/exact-studio.sh: the list of copied modules is missing"]
  for (let file = queue.pop(); file; file = queue.pop()) {
    const path = join(studio, "exact", file)
    if (seen.has(file) || !existsSync(path)) continue
    seen.add(file)
    for (const found of readFileSync(path, "utf8").matchAll(/(?:from|import)\s*\(?"\.\/([\w.-]+\.ts)"/g)) queue.push(found[1]!)
  }
  return [...seen].filter(file => !staged.has(file)).map(file => `scripts/exact-studio.sh: ${file} is imported by the app but not copied into its build`)
}

export function screenProblems(studio: string): string[] {
  const files = readContracts(studio), root = "root.contract"
  const second = readFileSync(join(studio, "test/fixtures/second-root", root), "utf8")
  return [
    ...sessionProblems("app.contract", files["app.contract"]!), ...frameProblems(files), ...frameProblems({ ...Object.fromEntries(sharedFiles.map(file => [file, files[file]!])), [root]: second }),
    ...sourceProblems(files, new Set(hostBindings.map(binding => binding.name))),
    ...navigationProblems(files["registry.contract"]!, readFileSync(join(studio, "scripts/studio-editor.ts"), "utf8")),
    ...imports(second).filter(file => !openToRoots.includes(file)).map(file => `${root}: ${file} is private to Studio`),
    ...imports(files["app-account.contract"]!).filter(file => file === "work.contract").map(file => `app-account.contract: must not import ${file}`),
    ...Object.entries(files).flatMap(([file, source]) => handBuiltSwitches(file, source).map(found => `${file}:${found.line}: ${found.reason}`)),
    ...unstagedModules(studio),
  ]
}

if (import.meta.main) {
  const problems = screenProblems(join(import.meta.dir, ".."))
  for (const problem of problems) console.error(problem)
  if (problems.length) process.exit(1)
  console.log("screen rules: one frame, one owner, admitted sources, shared switches, every imported module copied")
}
