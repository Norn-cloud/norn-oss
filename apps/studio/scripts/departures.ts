import { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync } from "node:fs"
import { tmpdir } from "node:os"
import { basename, join, relative, resolve } from "node:path"
import ts from "typescript"
import declared, { baseAccent, offered, screens, type Declaration } from "./overrides.ts"
import { unwrapped } from "./page-source.ts"

export type Place = "page" | "block" | "style" | "screen"
export type Departure = {
  place: Place; app: string; screen: string; part: string; option: string; default: string; value: string; reason: string; at: string; declared: string
}
type Spot = { file: string; line: number; col: number; end_col: number }
export type CompiledMap = {
  sources: { file: string }[]
  nodes: (Spot & { component: string; chain: (Spot & { component: string })[]; bindings: { origin: string; attr?: string; at?: Spot }[] })[]
}

const styled: Readonly<Record<string, string>> = { "border-radius": "radius", "border-top-left-radius": "radius", "border-top-right-radius": "radius",
  "border-bottom-left-radius": "radius", "border-bottom-right-radius": "radius", "border-start-start-radius": "radius", "border-start-end-radius": "radius",
  "border-end-start-radius": "radius", "border-end-end-radius": "radius", "font-size": "type", "font-weight": "type", "font-family": "type",
  "line-height": "type", "box-shadow": "shadow", color: "colour", "background-color": "colour", "border-color": "colour" }

export function valueAt(text: string, column: number): string {
  const rest = Buffer.from(text, "utf8").subarray(column - 1).toString("utf8")
  const start = /^[\w-]+\s*=?\s*/.exec(rest)?.[0].length ?? 0
  let depth = 0, quote = ""
  for (let i = start; i < rest.length; i++) {
    const c = rest[i]!
    if (quote) { if (c === "\\") i++; else if (c === quote) quote = "" }
    else if (c === "\"" || c === "`") quote = c
    else if ("([{".includes(c)) depth++
    else if (")]}".includes(c)) depth--
    else if (/\s/.test(c) && !depth) return rest.slice(start, i)
  }
  return rest.slice(start).trim()
}

export function hardCoded(attr: string, value: string): boolean {
  const family = styled[attr]
  if (!family) return false
  const bare = value.replace(/"[a-z][A-Za-z]*(?:\.[A-Za-z][\w]*)+"/g, "")
  if (family === "colour") return /#[0-9a-f]{3,8}\b|\b(?:rgba?|hsla?|oklch|oklab|hwb)\(/i.test(bare)
  if (family === "shadow") return /"[^"]*\d[^"]*"/.test(bare)
  return [...bare.replace(/(?:==|!=|[<>]=?)\s*-?\d+(?:\.\d+)?/g, "").matchAll(/(?<![\w.])-?(\d+(?:\.\d+)?)/g)].some(match => Number(match[1]) !== 0)
}

export type Tokens = Readonly<Record<"radius" | "type", readonly { name: string; value: number }[]>>
export function themeTokens(forma: string): Tokens {
  const radius = [...forma.matchAll(/^\s+((?:radius|rail)\.\w+): length = (\d+(?:\.\d+)?)px$/gm)].filter(match => /radius/.test(match[1]!))
  const type = [...forma.matchAll(/^\s+(type\.\w+) = \d+ (\d+(?:\.\d+)?)rem\//gm)]
  return { radius: radius.map(match => ({ name: match[1]!, value: Number(match[2]) })), type: type.map(match => ({ name: match[1]!, value: Number(match[2]) * 16 })) }
}

function nearest(attr: string, value: string, tokens: Tokens) {
  const family = styled[attr], size = Number(value)
  if (attr === "font-weight") return "type weight"
  if ((family !== "radius" && family !== "type") || !Number.isFinite(size)) return family === "radius" ? "radius token" : "shared token"
  const best = [...tokens[family]].sort((a, b) => Math.abs(a.value - size) - Math.abs(b.value - size))[0]
  return best ? `${best.name} (${Math.round(best.value * 100) / 100})` : "shared token"
}

export function compiledStyles(map: CompiledMap, read: (file: string) => string, tokens: Tokens, app = "studio"): Omit<Departure, "reason" | "declared">[] {
  const files = new Map<string, string[]>(), sites = new Map<string, Omit<Departure, "reason" | "declared">>()
  for (const node of map.nodes) for (const { at, attr, origin } of node.bindings) {
    if (!at || !attr || !Object.hasOwn(styled, attr)) continue
    const lines = files.get(at.file) ?? read(at.file).split("\n")
    files.set(at.file, lines)
    const value = valueAt(lines[at.line - 1]!, at.col), key = `${at.file}:${at.line}:${at.col}`
    if (sites.has(key) || !hardCoded(attr, value)) continue
    sites.set(key, { place: "style", app, screen: basename(at.file), part: origin.startsWith("class:") ? origin.slice(6) : node.component,
      option: attr, default: nearest(attr, value, tokens), value, at: `exact/${basename(at.file)}:${at.line}` })
  }
  return [...sites.values()].sort((a, b) => a.at.localeCompare(b.at, "en", { numeric: true }))
}

export function compiledScreens(map: CompiledMap, root = "App", app = "studio"): Omit<Departure, "reason" | "declared">[] {
  const found = new Map<string, Omit<Departure, "reason" | "declared">>()
  for (const node of map.nodes) {
    const path = [node, ...node.chain], top = path.at(-1)!
    if (top.component !== root || path.length < 2) continue
    const screen = path.at(-2)!.component
    if (!Object.hasOwn(screens, screen) && !found.has(screen)) found.set(screen, { place: "screen", app, screen, part: "", option: "screen", default: "generated",
      value: "hand-written", at: `exact/${basename(top.file)}:${top.line}` })
  }
  return [...found.values()]
}

export function unmounted(map: CompiledMap, contracts: Readonly<Record<string, string>>): string[] {
  const live = new Set(map.nodes.flatMap(node => [node.component, ...node.chain.map(item => item.component)]))
  return Object.entries(contracts).flatMap(([file, text]) => text.split("\n").flatMap((line, index) => {
    const name = /^component (\w+)/.exec(line)?.[1]
    return name && !live.has(name) && !Object.hasOwn(offered, name) ? [`exact/${file}:${index + 1}: ${name}`] : []
  }))
}

const shapes: Readonly<Record<string, string>> = { calendar: "calendar", roster: "roster", timeline: "timeline", gallery: "gallery" }

export function pageDepartures(file: string, code: string, app: string): { found: Departure[]; needless: string[] } {
  const source = ts.createSourceFile(file, code, ts.ScriptTarget.Latest, true, ts.ScriptKind.TS)
  const last = source.statements.at(-1), found: Departure[] = [], needless: string[] = []
  if (!last || !ts.isExportAssignment(last) || !ts.isCallExpression(last.expression)) throw Error(file + ": expected a page")
  const line = (node: ts.Node) => `${file}:${source.getLineAndCharacterOfPosition(node.getStart()).line + 1}`
  const { arguments: args, expression } = last.expression
  const object = args[0] && ts.isObjectLiteralExpression(args[0]) ? args[0] : undefined
  const field = (name: string) => object?.properties.find((item): item is ts.PropertyAssignment =>
    ts.isPropertyAssignment(item) && ts.isIdentifier(item.name) && item.name.text === name)?.initializer
  const positional = ts.isIdentifier(expression) && expression.text === "screen"
  const id = object ? field("id") : args[0], accent = object ? field("accent") : args[2]
  const view = object ? field("view") : undefined
  if (!id || !ts.isStringLiteral(id) || !accent || (!positional && !view)) throw Error(file + ": expected a page")
  const screen = id.text
  const note = (node: ts.Expression, departs: boolean, wanted: "override" | "custom", item: Omit<Departure, "app" | "screen" | "reason" | "at" | "declared">) => {
    const { kind, reason } = unwrapped(node), right = kind === wanted
    if (departs) found.push({ ...item, app, screen, reason: right ? reason : "", at: line(node), declared: right ? line(node) : "" })
    else if (kind === wanted) needless.push(`${line(node)}: ${item.part} does not depart from the default`)
  }
  const color = unwrapped(accent).value
  if (!ts.isStringLiteral(color)) throw Error(file + ": expected a literal accent")
  note(accent, color.text !== baseAccent, "override", { place: "page", part: "page", option: "accent", default: baseAccent, value: color.text })
  const body = view ? unwrapped(view).value : undefined
  const blocks = positional ? args.slice(3) : body && ts.isArrayLiteralExpression(body) ? [...body.elements] : []
  const name = (node: ts.Expression) => {
    const { value } = unwrapped(node)
    if (!ts.isCallExpression(value)) throw Error(file + ": expected a block")
    return ts.isPropertyAccessExpression(value.expression) ? value.expression.name.text : value.expression.getText()
  }
  const own = blocks.some(block => ["workQueue", "interaction", "cashDesk"].includes(name(block)))
  if (view) note(view, own, "custom", { place: "screen", part: "", option: "screen", default: "generated", value: "hand-written" })
  else if (own) for (const block of blocks.filter(item => name(item) === "cashDesk"))
    note(block, true, "custom", { place: "screen", part: "", option: "screen", default: "generated", value: "hand-written" })
  for (const block of blocks) {
    const kind = name(block), call = unwrapped(block).value as ts.CallExpression
    if (kind === "cashDesk") continue
    const options = call.arguments[1], picked = kind === "chart" && options && ts.isObjectLiteralExpression(options)
      ? options.properties.find((item): item is ts.PropertyAssignment => ts.isPropertyAssignment(item) && item.name.getText() === "chartKind")?.initializer : undefined
    const chart = picked && ts.isStringLiteral(picked) ? picked.text : ""
    if (chart && chart !== "bar") note(block, true, "override", { place: "block", part: "UI.chart", option: "chartKind", default: "bar", value: chart })
    else note(block, Object.hasOwn(shapes, kind), "override", { place: "block", part: "UI." + kind, option: "shape", default: "table", value: shapes[kind] ?? "" })
  }
  return { found, needless }
}

export function match(found: readonly Omit<Departure, "reason" | "declared">[], list: readonly (Declaration & { at: string })[]) {
  const used = new Set<Declaration>()
  const all = found.map((item): Departure => {
    const own = list.find(entry => entry.kind === "custom" ? item.place === "screen" && entry.screen === item.screen
      : item.place === "style" && entry.screen === item.screen && entry.part === item.part && entry.option === item.option && entry.value === item.value)
    if (own) used.add(own)
    return { ...item, reason: own?.reason ?? "", declared: own?.at ?? "" }
  })
  return { all, stale: list.filter(entry => !used.has(entry)).map(entry => `${entry.at}: ${entry.screen} no longer departs from the default`) }
}

export function declarationLines(code: string, file: string, list: readonly Declaration[]): (Declaration & { at: string })[] {
  const source = ts.createSourceFile(file, code, ts.ScriptTarget.Latest, true, ts.ScriptKind.TS), lines: number[] = []
  const visit = (node: ts.Node) => {
    if (ts.isCallExpression(node) && ts.isIdentifier(node.expression) && ["override", "custom"].includes(node.expression.text))
      lines.push(source.getLineAndCharacterOfPosition(node.getStart()).line + 1)
    ts.forEachChild(node, visit)
  }
  visit(source)
  if (lines.length !== list.length) throw Error("Declare each departure with one direct override or custom call")
  return list.map((entry, index) => ({ ...entry, at: `${file}:${lines[index]}` }))
}

export function compile(root: string, checkout: string, staged = ""): { map: CompiledMap; dir: string } {
  const out = mkdtempSync(join(tmpdir(), "norn-departures-"))
  try {
    const run = (cmd: string[], cwd: string, env = {}) => {
      const result = Bun.spawnSync(cmd, { cwd, env: { ...process.env, ...env }, stdout: "pipe", stderr: "pipe", timeout: 300_000 })
      if (result.exitCode !== 0) throw Error(cmd.slice(0, 4).join(" ") + " failed\n" + ((text: string) => text.split("\n").filter(line => /\berror\b/i.test(line)).join("\n") || text.slice(-1200))(result.stderr.toString() || result.stdout.toString()))
      return result.stdout.toString()
    }
    const dir = staged || run(["bash", "scripts/exact-studio.sh", "stage"], root, { EXACT_CHECKOUT: checkout, EXACT_STUDIO_PREBUILT_ONLY: "1", EXACT_STUDIO_ID: "org.example.norn.departures" }).trim().split("\n").at(-1)!
    run(["bun", "exact.mjs", "contract", "types", "app.contract", "-o", "app.contract.d.ts"], dir)
    run(["bun", "exact.mjs", "contract", "build", "app.contract", "-o", join(out, "app.plan"), "--map"], dir)
    return { map: JSON.parse(readFileSync(join(out, "app.plan.map.json"), "utf8")) as CompiledMap, dir }
  } finally { rmSync(out, { recursive: true, force: true }) }
}

export function pageFiles(root: string): { file: string; app: string }[] {
  const own = readdirSync(join(root, "exact")).filter(file => file.endsWith(".screen.ts")).sort().map(file => ({ file: "exact/" + file, app: "studio" }))
  const packs = readdirSync(join(root, "packs")).sort().flatMap(pack => {
    const dir = join(root, "packs", pack, "exact")
    return existsSync(dir) ? readdirSync(dir).filter(file => file.endsWith(".screen.ts")).sort().map(file => ({ file: `packs/${pack}/exact/${file}`, app: pack })) : []
  })
  return [...own, ...packs]
}

if (import.meta.main) {
  const started = performance.now(), args = process.argv.slice(2), root = resolve(import.meta.dir, "..")
  const at = args.indexOf("--staged"), staged = at < 0 ? "" : resolve(args[at + 1] ?? ""), checkout = process.env.EXACT_CHECKOUT ?? ""
  if (!checkout && !staged) throw Error("Set EXACT_CHECKOUT to the pinned Exact checkout")
  const { map, dir } = compile(root, checkout, staged)
  const read = (file: string) => readFileSync(resolve(dir, file), "utf8")
  const tokens = themeTokens(readFileSync(join(root, "exact/app.forma"), "utf8"))
  const list = declarationLines(readFileSync(join(root, "scripts/overrides.ts"), "utf8"), "scripts/overrides.ts", declared)
  const app = match([...compiledScreens(map), ...compiledStyles(map, read, tokens)], list)
  const pages = pageFiles(root).map(({ file, app }) => pageDepartures(file, readFileSync(join(root, file), "utf8"), app))
  const contracts = Object.fromEntries(readdirSync(join(root, "exact")).filter(file => file.endsWith(".contract") && !file.endsWith(".test.contract"))
    .sort().map(file => [file, readFileSync(join(root, "exact", file), "utf8")]))
  const departures = [...pages.flatMap(page => page.found), ...app.all]
  const undeclared = departures.filter(item => !item.declared), unused = unmounted(map, contracts)
  const problems = [...app.stale, ...pages.flatMap(page => page.needless), ...unused.map(item => item + " is never shown; delete it")]
  if (args.includes("--json")) console.log(JSON.stringify({ format: "norn-departures/1", departures, undeclared: undeclared.length, problems }, null, 2))
  else {
    for (const item of departures) if (item.declared || args.includes("--all"))
      console.log([item.app, item.screen, item.part || "-", item.option, `${item.default} → ${item.value}`, item.reason || "NOT DECLARED", item.at].join("\t"))
    const counts = new Map<string, number>()
    for (const item of undeclared) counts.set(`${item.place} ${item.option}`, (counts.get(`${item.place} ${item.option}`) ?? 0) + 1)
    console.log(`${departures.length - undeclared.length} declared, ${undeclared.length} not declared${counts.size ? ": " + [...counts].map(([key, count]) => `${count} ${key}`).join(", ") : ""}; ${problems.length} other problems; ${((performance.now() - started) / 1000).toFixed(1)}s`)
    for (const problem of problems) console.error(problem)
  }
  if (args.includes("--check") && (undeclared.length || problems.length)) {
    for (const item of undeclared) console.error(`${item.at}: ${item.part || item.screen} ${item.option} ${item.value} is not declared; use ${item.default} or declare it`)
    process.exit(1)
  }
}
