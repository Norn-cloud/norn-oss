import { readFileSync, readdirSync, writeFileSync } from "node:fs"
import { createHash } from "node:crypto"
import { dirname, join, relative, resolve } from "node:path"
import ts from "typescript"
import { hostOperations } from "./binding-admission.ts"
import { allowedNativeRoute } from "./operations-host.ts"
import { nativeCli } from "./native-cli.ts"
import { actionKinds } from "./studio-actions.ts"
import { lawKinds } from "./studio-laws.ts"
import { kindLabels } from "./studio-type-editor.ts"
import { renderedKinds } from "../exact/installed-views.ts"
import { generatedCoverage, projectModel } from "../exact/generated-model.ts"

export type Mode = "see" | "do" | "author"
export type Outcome = "shown" | "committed" | "refused"
export type Admission = { capability: string; mode: Mode; site: string; blocked?: true }
export type Binding = { id: string; admits: Admission[] }
export type Control = { page: string; binding: string; site: string; outcomes: Outcome[] }
export type Surfaces = { format: "norn-ui-surfaces/1"; sources: Record<string, string[]>; roots: string[]; links: Record<string, string[]>; bindings: Binding[]; controls: Control[] }
export type Files = Readonly<Record<string, string>>
export type Route = { method: string; template: string; commits: boolean }
type Named = { id: string; name: string; arity: number }

const place = (file: string, line: number) => file + ":" + line

export function parseRoutes(text: string): Route[] {
  const body = text.slice(text.indexOf("ROUTE_TABLE: &[RouteMeta]"))
  const routes = [...body.matchAll(/method: "(\w+)",\s*template: "([^"]+)",[^}]*?effect: RouteEffect::(\w+)/g)]
    .map(match => ({ method: match[1]!, template: match[2]!, commits: match[3] === "Commits" }))
  if (!routes.length || routes.length !== (body.match(/\btemplate: "/g) ?? []).length) throw Error("The engine route table changed shape")
  return routes
}

function argumentCount(text: string, open: number) {
  let depth = 0, count = 0, filled = false, quote = ""
  for (let i = open; i < text.length; i++) {
    const c = text[i]!
    if (quote) { if (c === "\\") i++; else if (c === quote) quote = ""; continue }
    if (c === '"' || c === "`") { quote = c; filled = true; continue }
    if ("([{".includes(c)) { depth++; if (depth > 1) filled = true; continue }
    if (")]}".includes(c)) { if (--depth === 0) return filled ? count + 1 : 0; continue }
    if (c === "," && depth === 1) count++
    else if (!/\s/.test(c)) filled = true
  }
  return -1
}

type Block = { name: string; file: string; line: number; lines: string[] }

function components(files: Files): Block[] {
  const blocks: Block[] = []
  for (const [file, text] of Object.entries(files)) {
    let current: Block | undefined
    for (const [index, line] of text.split("\n").entries()) {
      if (/^\S/.test(line)) {
        const name = /^component (\w+)/.exec(line)?.[1]
        current = name ? { name, file, line: index + 1, lines: [line] } : undefined
        if (current) blocks.push(current)
      } else current?.lines.push(line)
    }
  }
  return blocks
}

const escaped = (name: string) => name.replace(/[$]/g, "\\$&")

const indent = (line: string) => line.search(/\S/)

function nested(lines: readonly string[], from: number): string[] {
  const depth = indent(lines[from]!), end = lines.findIndex((line, index) => index > from && line.trim() !== "" && indent(line) <= depth)
  return lines.slice(from + 1, end < 0 ? undefined : end)
}

const matched = (block: Block, name: string) => {
  const head = new RegExp(`^\\s*match\\s+(?:first\\()?${name}\\b`)
  return block.lines.flatMap((line, index) => head.test(line) ? [nested(block.lines, index)] : [])
}

const refuses = (body: string[]) => /\.(?:code|refusal|status|outcome|error)\b/.test(body.join("\n")) ||
  body.some((line, index) => line.trim() === "case none" && indent(line) === indent(body[0]!) && nested(body, index).some(inner => inner.trim() !== ""))

function outcomes(block: Block, target: string, kind: string): Outcome[] {
  const name = escaped(target)
  const rest = block.lines.filter(line => !new RegExp(`^\\s*(?:resource|mutation|send)\\s+${name}\\b`).test(line)).join("\n")
  const read = new RegExp(`(?:\\bmatch\\s+(?:first\\()?${name}\\b|\\bfirst\\(${name}\\)|\\b${name}\\.\\w|\\bin ${name}\\b|=\\(?${name}\\b|\\b${name}\\s+case\\b)`).test(rest)
  if (!read) return []
  if (kind === "resource") return ["shown"]
  const fails = new RegExp(`\\bfailed\\(${name}\\)`).test(rest) || matched(block, name).some(refuses)
  return fails ? ["shown", "committed", "refused"] : ["shown", "committed"]
}

export function readScreens(files: Files, bindings: readonly Named[]) {
  const blocks = components(files), names = new Set(blocks.map(block => block.name))
  const key = (block: Block) => block.file + "#" + block.name
  const byName = new Map<string, Block[]>()
  for (const block of blocks) byName.set(block.name, [...byName.get(block.name) ?? [], block])
  const imports = new Map(Object.entries(files).map(([file, text]) => [file, new Map([...text.matchAll(/^use ([^"]+) from "\.\/([^"]+)"/gm)]
    .flatMap(match => match[1]!.split(",").map(name => [name.trim(), match[2]!] as const)))]))
  const target = (from: Block, name: string) => {
    const options = byName.get(name)!
    const file = imports.get(from.file)?.get(name) ?? from.file
    return options.find(block => block.file.endsWith("/" + file) || block.file === file)
  }
  const links: Record<string, string[]> = {}, controls: Control[] = []
  for (const block of blocks) {
    const used = new Set<string>()
    for (const [offset, line] of block.lines.entries()) {
      if (!offset) continue
      const child = /^\s+([A-Z]\w*)\(/.exec(line)?.[1]
      if (child && names.has(child)) {
        const next = target(block, child)
        if (next) used.add(key(next))
      }
      const call = /^\s+(resource|send)\s+(\w+)\s*=\s*(\w+)\(/.exec(line)
      if (!call) continue
      const [text, kind, variable, name] = call
      const same = bindings.filter(binding => binding.name === name)
      if (!same.length) continue
      const count = argumentCount(line, text.length - 1)
      const binding = same.find(item => item.arity === count)
      const site = place(block.file, block.line + offset)
      if (!binding) throw Error(site + ": " + name + " is not admitted with " + count + " values")
      controls.push({ page: key(block), binding: binding.id, site, outcomes: outcomes(block, variable!, kind!) })
    }
    if (used.size) links[key(block)] = [...used].sort()
  }
  return { links, controls, pages: blocks.map(key) }
}

type Call = { path: string; method: string; site: string }
type Unit = { calls: Call[]; uses: Set<string>; members: Set<string>; endpoints: Set<string> }
type Module = { source: ts.SourceFile; imports: Map<string, [string, string]>; units: Map<string, ts.Node>; consts: Map<string, ts.Expression>; exported: Map<string, string> }

const hole = "\u0000"
const routeText = /^\u0000*(?:\/api\/host)?(\/v[12]\/[^?]*)/
const sdkActions: Readonly<Record<string, string>> = { preflight: "/preflight", submit: "", authorize: "/capability" }

const cross = (left: readonly string[], right: readonly string[]) => left.flatMap(a => right.map(b => a + b))

function flatten(node: ts.Expression, module: Module, seen: ReadonlySet<ts.Node>): string[] {
  if (ts.isParenthesizedExpression(node)) return flatten(node.expression, module, seen)
  if (ts.isStringLiteralLike(node)) return [node.text]
  if (ts.isConditionalExpression(node)) return [...flatten(node.whenTrue, module, seen), ...flatten(node.whenFalse, module, seen)]
  if (ts.isBinaryExpression(node) && node.operatorToken.kind === ts.SyntaxKind.PlusToken)
    return cross(flatten(node.left, module, seen), flatten(node.right, module, seen))
  if (ts.isTemplateExpression(node)) return node.templateSpans.reduce(
    (texts, span) => cross(cross(texts, flatten(span.expression, module, seen)), [span.literal.text]), [node.head.text])
  if (ts.isIdentifier(node)) {
    const value = scoped(node, module)
    if (value && !seen.has(value)) {
      const texts = flatten(value, module, new Set([...seen, value]))
      if (!texts.includes(hole)) return texts
    }
  }
  return [hole]
}

function scoped(node: ts.Identifier, module: Module) {
  for (let scope: ts.Node | undefined = node.parent; scope; scope = scope.parent) {
    if (!ts.isBlock(scope) && !ts.isSourceFile(scope)) continue
    for (const statement of scope.statements) if (ts.isVariableStatement(statement) && statement.declarationList.flags & ts.NodeFlags.Const)
      for (const item of statement.declarationList.declarations)
        if (ts.isIdentifier(item.name) && item.name.text === node.text && item.initializer) return item.initializer
  }
  return module.consts.get(node.text)
}

function methodOf(node: ts.Node) {
  let stored = false, sent = false
  for (let at: ts.Node | undefined = node; at; at = at.parent) {
    if (ts.isVariableDeclaration(at) && !sent) stored = true
    if (ts.isCallExpression(at) && at.expression.getText() !== "encodeURIComponent") {
      sent = true
      const init = at.arguments[1]
      if (init && (ts.isIdentifier(init) || ts.isCallExpression(init))) return "?GET"
      const found = /\bmethod:\s*"(\w+)"/.exec(at.arguments.map(item => item.getText()).join(","))
      if (found) return found[1]!
    }
    if (ts.isFunctionLike(at)) {
      const methods = new Set([...at.getText().matchAll(/\bmethod:\s*"(\w+)"/g)].map(match => match[1]!))
      return stored && methods.size === 1 ? "?" + [...methods][0]! : "GET"
    }
  }
  return "GET"
}

export class Program {
  private readonly modules = new Map<string, Module>()
  private readonly units = new Map<string, Unit>()

  constructor(files: Files) {
    for (const [file, text] of Object.entries(files)) {
      const source = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true)
      const module: Module = { source, imports: new Map(), units: new Map(), consts: new Map(), exported: new Map() }
      for (const statement of source.statements) {
        if (ts.isImportDeclaration(statement) && ts.isStringLiteral(statement.moduleSpecifier) && statement.moduleSpecifier.text.startsWith(".")) {
          const named = statement.importClause?.namedBindings
          const from = join(dirname(file), statement.moduleSpecifier.text)
          if (!statement.importClause?.isTypeOnly && named && ts.isNamedImports(named))
            for (const item of named.elements) if (!item.isTypeOnly) module.imports.set(item.name.text, [from, (item.propertyName ?? item.name).text])
        } else if (ts.isExportDeclaration(statement) && statement.moduleSpecifier && ts.isStringLiteral(statement.moduleSpecifier) &&
          statement.exportClause && ts.isNamedExports(statement.exportClause) && !statement.isTypeOnly) {
          const from = join(dirname(file), statement.moduleSpecifier.text)
          for (const item of statement.exportClause.elements) module.exported.set(item.name.text, from + "#" + (item.propertyName ?? item.name).text)
        } else if ((ts.isFunctionDeclaration(statement) || ts.isClassDeclaration(statement)) && statement.name) module.units.set(statement.name.text, statement)
        else if (ts.isVariableStatement(statement)) for (const item of statement.declarationList.declarations)
          if (ts.isIdentifier(item.name) && item.initializer) {
            module.units.set(item.name.text, item.initializer)
            module.consts.set(item.name.text, item.initializer)
          }
      }
      this.modules.set(file, module)
    }
  }

  unit(node: ts.Node, file: string): Unit {
    const module = this.modules.get(file)!
    const unit: Unit = { calls: [], uses: new Set(), members: new Set(), endpoints: new Set() }
    const site = (at: ts.Node) => place(file, module.source.getLineAndCharacterOfPosition(at.getStart()).line + 1)
    const walk = (at: ts.Node) => {
      const joined = ts.isStringLiteralLike(at) || ts.isTemplateExpression(at) ||
        ts.isBinaryExpression(at) && at.operatorToken.kind === ts.SyntaxKind.PlusToken
      if (joined) {
        if (this.compared(at)) return
        let found = false
        for (const text of flatten(at as ts.Expression, module, new Set())) {
          const path = routeText.exec(text)?.[1]
          if (path && !path.endsWith("/")) unit.calls.push({ path, method: methodOf(at), site: site(at) })
          const endpoint = /^\/api\/(?:studio|me|work\/\w+)/.exec(text)?.[0]
          if (endpoint) unit.endpoints.add(endpoint)
          found ||= !!path
        }
        if (found) return
      }
      if (ts.isCallExpression(at) && ts.isPropertyAccessExpression(at.expression) && /(?:^|\.)transport\.client$/.test(at.expression.expression.getText())) {
        const verb = at.expression.name.text, suffix = sdkActions[verb]
        if (suffix === undefined) throw Error(site(at) + ": the route behind client." + verb + " is unknown")
        unit.calls.push({ path: "/v2/actions/" + hole + suffix, method: "POST", site: site(at) })
      }
      if (ts.isIdentifier(at) && !(ts.isPropertyAccessExpression(at.parent) && at.parent.name === at) && !(ts.isPropertyAssignment(at.parent) && at.parent.name === at)) {
        if (module.imports.has(at.text)) unit.uses.add(module.imports.get(at.text)!.join("#"))
        else if (module.units.has(at.text)) unit.uses.add(file + "#" + at.text)
      }
      ts.forEachChild(at, walk)
    }
    walk(node)
    return unit
  }

  private compared(node: ts.Node) {
    const parent = node.parent
    return ts.isBinaryExpression(parent) && [ts.SyntaxKind.EqualsEqualsEqualsToken, ts.SyntaxKind.ExclamationEqualsEqualsToken].includes(parent.operatorToken.kind) ||
      ts.isCallExpression(parent) && ts.isPropertyAccessExpression(parent.expression) && ["startsWith", "slice", "includes"].includes(parent.expression.name.text)
  }

  declared(id: string): Unit | undefined {
    const known = this.units.get(id)
    if (known) return known
    const at = id.lastIndexOf("#"), file = id.slice(0, at), node = this.modules.get(file)?.units.get(id.slice(at + 1))
    if (!node) return undefined
    const unit = this.unit(node, file)
    this.units.set(id, unit)
    return unit
  }

  reach(start: readonly Unit[], from: readonly string[] = []) {
    const calls: Call[] = [], endpoints = new Set<string>(), seen = new Set<string>(), queue = [...from]
    const take = (unit: Unit) => {
      calls.push(...unit.calls)
      for (const item of unit.endpoints) endpoints.add(item)
      queue.push(...unit.uses)
    }
    start.forEach(take)
    for (let id = queue.pop(); id !== undefined; id = queue.pop()) {
      if (seen.has(id)) continue
      seen.add(id)
      const at = id.lastIndexOf("#"), moved = this.modules.get(id.slice(0, at))?.exported.get(id.slice(at + 1))
      if (moved) queue.push(moved)
      const unit = this.declared(id)
      if (unit) take(unit)
    }
    return { calls, endpoints, seen }
  }

  text(id: string) {
    const at = id.lastIndexOf("#")
    return this.modules.get(id.slice(0, at))?.units.get(id.slice(at + 1))?.getText() ?? ""
  }

  branches(file: string, fn: string, variable: string) {
    const node = this.modules.get(file)?.units.get(fn)
    if (!node) throw Error("Missing " + file + "#" + fn)
    const found = new Map<string, Unit[]>()
    const add = (name: string, at: ts.Node) => found.set(name, [...found.get(name) ?? [], this.unit(at, file)])
    const compared = (at: ts.Expression) => [...at.getText().matchAll(new RegExp(`(?<!["\\w.])${variable} === "([\\w./-]+)"`, "g"))].map(match => match[1]!)
    const walk = (at: ts.Node) => {
      if (ts.isIfStatement(at)) for (const name of compared(at.expression)) add(name, at.thenStatement)
      if (ts.isCaseClause(at) && ts.isStringLiteral(at.expression)) at.statements.forEach(item => add((at.expression as ts.StringLiteral).text, item))
      ts.forEachChild(at, walk)
    }
    walk(node)
    return found
  }
}

const pattern = (template: string) => new RegExp("^" + template.split(/\{[^}]+\}/).map(part => part.replace(/[.*+?^$()|[\]\\]/g, "\\$&")).join("[^/]+") + "$")

export function resolveCall(call: Pick<Call, "path" | "method">, routes: readonly Route[]): Route[] {
  const guessed = call.method.startsWith("?"), method = call.method.replace("?", "")
  const path = call.path.replace(new RegExp(hole + "+", "g"), hole)
  const whole = routes.filter(route => {
    if (!pattern(route.template).test(path)) return false
    const segments = route.template.split("/")
    return path.split("/").every((part, index) => part !== hole || /^\{[^}]+\}$/.test(segments[index] ?? ""))
  })
  const literal = whole.filter(route => route.template === path)
  const named = path.split("/").filter(part => part !== hole && part.includes(hole))
  const open = named.length ? routes.filter(route => new RegExp("^" + path.split(hole).map(part => part.replace(/[.*+?^$()|[\]\\]/g, "\\$&")).join("[^/]+") + "$").test(route.template)) : []
  const matches = literal.length ? literal : open.length ? open : whole
  const exact = matches.filter(route => route.method === method)
  const found = exact.length ? exact : guessed ? matches : []
  return found.length ? found : [{ method, template: path.replaceAll(hole, "{}"), commits: method !== "GET" }]
}

export const sample = (template: string) => template.replace(/\{[^}]+\}/g, "sample.one")

export type Claim = { binding: string; capability: string; mode: Mode; site: string }

export function assemble(input: { screens: Files; client: Files; server: Files; bindings: readonly Named[]; routes: readonly Route[]
  claims: readonly Claim[]; relayed: (method: string, path: string) => boolean; root: string }): Omit<Surfaces, "sources"> {
  const screens = readScreens(input.screens, input.bindings)
  const client = new Program(input.client), server = new Program(input.server)
  const answers = client.branches("exact/app.ts", "answer", "name")
  const behind = (endpoint: string) => server.reach([], endpoint === "/api/me" ? [] :
    [endpoint === "/api/studio" ? "scripts/studio-runtime.ts#studioRuntime" : "scripts/studio-runtime.ts#readCatalog"])
  const cache = new Map<string, ReturnType<typeof behind>>()
  const bindings = input.bindings.map(({ id, name }): Binding => {
    const admits = new Map<string, Admission>()
    const add = (item: Admission) => { const key = item.mode + " " + item.capability; if (!admits.has(key)) admits.set(key, item) }
    const local = client.reach(answers.get(name) ?? [])
    for (const [calls, direct] of [[local.calls, true], ...[...local.endpoints].map(endpoint => {
      if (!cache.has(endpoint)) cache.set(endpoint, behind(endpoint))
      return [cache.get(endpoint)!.calls, false] as const
    })] as const) for (const call of calls) for (const route of resolveCall(call, input.routes)) {
      const blocked = direct && !input.relayed(route.method, sample(route.template))
      add({ capability: `route:${route.method} ${route.template}`, mode: route.commits ? "do" : "see", site: call.site, ...blocked ? { blocked: true as const } : {} })
    }
    for (const claim of input.claims) if (claim.binding === id) add({ capability: claim.capability, mode: claim.mode, site: claim.site })
    return { id, admits: [...admits.values()].sort((a, b) => a.capability < b.capability ? -1 : a.capability > b.capability ? 1 : a.mode < b.mode ? -1 : 1) }
  })
  return { format: "norn-ui-surfaces/1", roots: [input.root], links: screens.links, bindings, controls: screens.controls }
}

const record = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value)
const list = (value: unknown): Record<string, unknown>[] => Array.isArray(value) ? value.filter(record) : []
const kebab = (name: string) => name.replace(/[A-Z]/g, letter => "-" + letter.toLowerCase())

function kindOf(type: unknown): string {
  if (!record(type) || typeof type.kind !== "string") return ""
  return type.kind === "option" ? kindOf(type.inner) : type.kind
}

export function modelClaims(artifacts: readonly unknown[]): Claim[] {
  const claims: Claim[] = []
  const add = (binding: string, capability: string, mode: Mode, site: string) => claims.push({ binding, capability, mode, site })
  const model = projectModel(artifacts), generated = "exact/generated-model.ts#generatedCoverage"
  const covered = new Set(generatedCoverage(model).flatMap(item => item.covers))
  for (const object of model.objects) {
    if (!covered.has("render:object:" + object.type)) continue
    add("workQueue", "object:" + object.type, "see", generated)
    if (covered.has("render:lifecycle:" + object.type)) for (const state of object.lifecycle?.states ?? []) add("workQueue", "state:" + object.type + "." + state, "see", generated)
  }
  for (const action of model.actions) if (covered.has("act:action:" + action.id)) {
    add("submitStep", "action:" + action.id, "do", generated)
    for (const refusal of action.refusals) add("submitStep", "refusal:" + refusal.code, "see", generated)
  }
  for (const artifact of artifacts) {
    const payload = record(artifact) && record(artifact.payload) ? artifact.payload : {}
    const slot = record(payload.extensions) ? payload.extensions["norn.v2/1.0.0"] : undefined
    for (const view of list(record(slot) ? slot.views : undefined))
      if (typeof view.viewId === "string" && list(view.select).every(column => (renderedKinds as readonly string[]).includes(kindOf(column.ty))))
        add("installedViews", "view:" + view.viewId, "see", "exact/installed-views.ts#renderedKinds")
  }
  return claims
}

export function authorClaims(server: Files): Claim[] {
  const program = new Program(server), reached = program.reach([], ["scripts/studio-runtime.ts#studioRuntime"]).seen
  const claims: Claim[] = [], text = (id: string) => program.text(id)
  const add = (capability: string, site: string) => claims.push({ binding: "studioEdit", capability, mode: "author", site })
  for (const [id, kinds] of [["scripts/studio-actions.ts#actionKinds", actionKinds], ["scripts/studio-laws.ts#lawKinds", lawKinds]] as const)
    if (reached.has(id)) for (const kind of kinds) add("kind:" + kebab(kind), id)
  for (const id of ["scripts/domain-source.ts#domainProgram", "scripts/model-source.ts#modelProgram"])
    if (reached.has(id)) for (const match of text(id).matchAll(/\bNorn\.(\w+)\(/g)) add("kind:" + kebab(match[1]!), id)
  if (reached.has("scripts/studio-type-editor.ts#kindLabels")) for (const kind of Object.keys(kindLabels)) add("type:" + kind, "scripts/studio-type-editor.ts#kindLabels")
  for (const id of reached) if (/\bnativeCli\(\)/.test(text(id))) for (const match of text(id).matchAll(/(?:\brun\(|\bbinary,\s*|\bnativeCli\(\),\s*)"([a-z-]+)"/g)) add("command:" + match[1]!, id)
  for (const id of reached) if (/\bnativeCli\(\), "mcp"/.test(text(id))) for (const match of text(id).matchAll(/"tools\/call", params: \{ name: "([a-z_]+)"/g)) add("tool:" + match[1]!, id)
  return claims
}

function read(root: string, dir: string, keep: (name: string) => boolean): Files {
  return Object.fromEntries(readdirSync(join(root, dir)).filter(keep).sort().map(name => [dir + "/" + name, readFileSync(join(root, dir, name), "utf8")]))
}

const notConcepts = new Set(["type:named", "kind:invariant", "kind:lifecycle", "kind:refuse-if", "command:compile"])

export function collect(root: string, repo: string): Surfaces {
  const screens = read(root, "exact", name => name.endsWith(".contract") && !name.endsWith(".test.contract"))
  const client = read(root, "exact", name => name.endsWith(".ts") && !name.endsWith(".test.ts"))
  const scripts = read(root, "scripts", name => /^(?:studio-|operations-host|domain-source|model-source|work-|view-|native-cli)/.test(name) && name.endsWith(".ts") && !name.endsWith(".test.ts"))
  const server = { ...client, ...scripts }
  const compiled = Bun.spawnSync([nativeCli(), "compile", "."], { cwd: root, timeout: 60_000, stdout: "pipe", stderr: "pipe" })
  if (compiled.exitCode !== 0) throw Error("The app model does not compile: " + (compiled.stderr.toString() || compiled.stdout.toString()).slice(0, 400))
  const artifacts: unknown = JSON.parse(compiled.stdout.toString())
  if (!Array.isArray(artifacts)) throw Error("The compiled app model is not a list")
  const claims = [...modelClaims(artifacts), ...authorClaims(server),
    ...renderedKinds.map((kind): Claim => ({ binding: "installedViews", capability: "value:" + kind, mode: "see", site: "exact/installed-views.ts#renderedKinds" }))]
    .filter(claim => !notConcepts.has(claim.capability))
  const facts = assemble({ screens, client, server, claims, relayed: allowedNativeRoute, root: "exact/app.contract#App",
    bindings: hostOperations, routes: parseRoutes(readFileSync(join(repo, "crates/norn-api/src/route_table.rs"), "utf8")) })
  const files = Object.entries({ ...screens, ...server }).sort(([a], [b]) => a < b ? -1 : 1)
  const sources: Record<string, string[]> = {}
  for (const [path, text] of files) (sources[createHash("sha256").update(text).digest("hex")] ??= []).push(path)
  return { ...facts, sources }
}

export const render = (surfaces: Surfaces) => JSON.stringify(surfaces, null, 1) + "\n"

if (import.meta.main) {
  const root = resolve(import.meta.dir, ".."), path = join(root, "ui-surfaces.json")
  const next = render(collect(root, resolve(root, "../..")))
  if (process.argv.includes("--check")) {
    if (readFileSync(path, "utf8") !== next) {
      console.error(relative(process.cwd(), path) + " is out of date. Run bun scripts/ui-surfaces.ts and commit the result.")
      process.exit(1)
    }
  } else writeFileSync(path, next)
}
