import { existsSync, readFileSync, readdirSync, statSync, writeFileSync } from "node:fs"
import { dirname, join, relative, resolve } from "node:path"
import { createHash } from "node:crypto"
import { nativeCli } from "./native-cli.ts"

export const modes = ["render", "act", "author"] as const
export type Mode = typeof modes[number]
export type Cover = { cap: string; mode: "render" | "author" }
export type SurfaceBinding = { id: string; name: string; effect: string; surfaces: readonly string[]; covers: readonly Cover[] }
export type Renderer = { binding: string; families: readonly string[]; kinds: readonly string[] }
export type Surfaces = { bindings: readonly SurfaceBinding[]; renderers: readonly Renderer[] }
export type Receipt = { action: string; surface: string; outcome: string; receipt: string; run: string; at: string }
export type CoverageConfig = { model: string; openapi: string; schemas: string | undefined; surfaces: string; sources: string[]; baseline: string; act: string | undefined; base: string[] }
export type Facts = {
  cap: Map<string, string>
  need: [string, Mode][]
  valueKind: Map<string, string>
  part: [string, string, string][]
  binding: Map<string, SurfaceBinding>
  live: Set<string>
  covers: [string, string, Cover["mode"]][]
  renderer: [string, string][]
  renders: [string, string][]
  receipt: Receipt[]
  waived: Map<Mode, Set<string>>
  producer: Producer
}
export type Producer = { cli: { version: unknown; contractSha256: string }; modelSha256: string }
export type Diagnostic = { rule: string; mode?: Mode; subject: string; detail?: string }
export type How = "derived" | "declared" | "receipt"

type Json = Record<string, unknown>
const record = (v: unknown): v is Json => !!v && typeof v === "object" && !Array.isArray(v)
const text = (v: unknown): v is string => typeof v === "string" && v.length > 0
const list = (v: unknown): unknown[] => Array.isArray(v) ? v : []
const valueFamily = "ir.CoreType.kind"
const skipped = new Set(["description", "title", "examples", "default", "$comment"])
const methods = ["get", "put", "post", "delete", "patch"]
const versioned = /[/@]\d+(\.\d+)*$/

function schemaCaps(doc: Json, prefix: string, add: (id: string, family: string) => void) {
  const defs = { ...(record(doc.definitions) ? doc.definitions : {}), ...(record(doc.$defs) ? doc.$defs : {}),
    ...(record(doc.components) && record(doc.components.schemas) ? doc.components.schemas : {}) }
  const emit = (owner: string, path: string[], value: unknown) => {
    if (!text(value) || versioned.test(value) || [owner, ...path].some(part => /version$/i.test(part))) return
    const family = prefix + "." + [owner, ...path].join(".")
    add(prefix + ":" + [owner, ...path].join(".") + "/" + value, family)
  }
  const walk = (node: unknown, owner: string, path: string[]) => {
    if (Array.isArray(node)) return node.forEach(item => walk(item, owner, path))
    if (!record(node)) return
    if (node.const !== undefined) emit(owner, path, node.const)
    if (Array.isArray(node.enum)) node.enum.forEach(value => emit(owner, path, value))
    for (const [key, child] of Object.entries(node)) {
      if (skipped.has(key) || key === "const" || key === "enum") continue
      if (key === "properties" && record(child))
        for (const [name, property] of Object.entries(child)) walk(property, owner, [...path, name])
      else walk(child, owner, path)
    }
  }
  for (const [name, def] of Object.entries(defs)) walk(def, name, [])
}

function cli(args: string[], cwd: string) {
  const result = Bun.spawnSync([nativeCli(), ...args], { cwd, timeout: 60000, stdout: "pipe", stderr: "pipe" })
  if (result.exitCode !== 0) throw Error("norn " + args.join(" ") + " failed with " + nativeCli() + ": " +
    (result.stderr.toString().trim() || result.stdout.toString().trim()).split("\n").slice(-3).join(" "))
  return result.stdout.toString()
}

const digest = (value: string) => "sha256:" + createHash("sha256").update(value).digest("hex")

export function modelDigest(facts: Pick<Facts, "cap" | "part">) {
  const caps = [...facts.cap].filter(([, f]) => f.startsWith("model.")).sort(([a], [b]) => a.localeCompare(b))
  const parts = [...facts.part].sort((a, b) => a.join(" ").localeCompare(b.join(" ")))
  return digest(JSON.stringify({ caps, parts }))
}

export function engineFacts(api: unknown, schemas: string | undefined, add: (id: string, family: string) => void) {
  if (!record(api) || !record(api.paths) || !record(api.components) || !record(api.components.schemas))
    throw Error("Invalid runtime OpenAPI")
  for (const [path, item] of Object.entries(api.paths))
    for (const method of methods) if (record(item) && item[method]) add("route:" + method.toUpperCase() + " " + path, "engine.route")
  const category = api.components.schemas.RefusalCategory
  if (!record(category) || !Array.isArray(category.enum) || !category.enum.length) throw Error("Missing refusal categories")
  for (const value of category.enum) add("refusal-category:" + value, "engine.refusal_category")
  schemaCaps(api, "wire", add)
  if (schemas === undefined) return
  const files = readdirSync(schemas).filter(f => f.endsWith(".schema.json")).sort()
  if (!files.length) throw Error("No IR schemas in " + schemas)
  for (const file of files) schemaCaps(JSON.parse(readFileSync(join(schemas, file), "utf8")), "ir", add)
}

function valueKindOf(type: unknown): string | undefined {
  if (!record(type) || !text(type.kind)) return undefined
  if (type.kind === "option") return valueKindOf(type.inner)
  if (type.kind === "decimal" && record(type.unit)) return "quantity"
  return type.kind
}

function effects(payload: Json, action: Json) {
  const found = new Set<string>()
  if (list(action.commands).length) { found.add("external"); found.add("async") }
  if (payload.idempotent === true) found.add("idempotent")
  if (list(payload.writes).some(w => record(w) && w.change === "deleted")) found.add("destructive")
  const declared = record(action.uiEffects) ? action.uiEffects : record(payload.uiEffects) ? payload.uiEffects : {}
  if (declared.irreversible === true) found.add("irreversible")
  if (declared.destructive === true) found.add("destructive")
  for (const currency of list(declared.money)) found.add("money:" + currency)
  for (const code of list(declared.errorCodes)) found.add("error:" + code)
  for (const code of list(declared.resultCodes)) found.add("result:" + code)
  return found
}

export function modelFacts(artifacts: unknown, add: (id: string, family: string) => void, kind: (owner: string, item: string, k: string) => void) {
  if (!Array.isArray(artifacts)) throw Error("Compiled model is not an artifact array")
  for (const artifact of artifacts) {
    if (!record(artifact) || !record(artifact.payload)) continue
    const payload = artifact.payload
    const ext = record(payload.extensions) && record(payload.extensions["norn.v2/1.0.0"]) ? payload.extensions["norn.v2/1.0.0"] : {}
    if (ext.synthesizedStub === true) continue
    for (const marking of list(payload.markings)) if (record(marking) && text(marking.id)) add("marking:" + marking.id, "model.marking")
    for (const ledger of list(ext.ledgers)) if (record(ledger) && text(ledger.id)) add("ledger:" + ledger.id, "model.ledger")
    for (const refusal of list(ext.refusals)) if (record(refusal) && text(refusal.code)) {
      add("refusal:" + refusal.code, "model.refusal")
    }
    const object = record(ext.object) ? ext.object : undefined
    if (object && text(object.name)) {
      add("object:" + object.name, "model.object")
      if (record(object.properties)) for (const [name, property] of Object.entries(object.properties)) {
        const id = "property:" + object.name + "." + name
        add(id, "model.property")
        const k = record(property) ? valueKindOf(property.type) : undefined
        if (k) kind(id, id, k)
      }
      const lifecycle = record(object.lifecycle) ? object.lifecycle : undefined
      for (const state of list(lifecycle?.states)) if (text(state)) add("state:" + object.name + "." + state, "model.state")
    }
    const type = record(payload.objectType) && text(payload.objectType.name) ? payload.objectType : undefined
    if (type) for (const machine of list(type.lifecycles)) for (const transition of list(record(machine) ? machine.transitions : [])) {
      if (!record(transition) || !text(transition.id)) continue
      add("transition:" + type.name + "." + transition.id, "model.transition")
      if (record(transition.trigger) && transition.trigger.kind === "timer") add("timer:" + type.name + "." + transition.id, "model.timer")
    }
    for (const view of list(ext.views)) {
      if (!record(view) || !text(view.viewId)) continue
      add("view:" + view.viewId, "model.view")
      for (const column of list(view.select)) {
        const k = record(column) && text(column.name) ? valueKindOf(column.ty) : undefined
        if (k && record(column)) kind("view:" + view.viewId, "view:" + view.viewId + "." + column.name, k)
      }
    }
    const action = record(ext.action) ? ext.action : undefined
    const id = action && record(action.contract) && text(action.contract.actionId) ? action.contract.actionId : undefined
    if (!action || !id) continue
    add("action:" + id, "model.action")
    for (const effect of effects(payload, action)) add("effect:" + id + "/" + effect, "model.effect")
    const basis = record(action.decisionBasis) ? action.decisionBasis.kind : action.decisionBasis
    if (text(basis)) add("basis:" + id + "/" + basis, "model.basis")
    for (const timer of list(action.timers)) if (record(timer) && text(timer.id)) add("timer:" + id + "." + timer.id, "model.timer")
  }
}

const empty = () => new Map<Mode, Set<string>>(modes.map(mode => [mode, new Set<string>()]))

export function readBaseline(raw: string, source: string) {
  const doc: unknown = JSON.parse(raw)
  if (!record(doc) || doc.format !== "norn-ui-coverage-baseline/1") throw Error("Invalid coverage baseline " + source)
  const pin = doc.producer
  const producer: Producer | undefined = record(pin) && record(pin.cli) && text(pin.cli.contractSha256) && text(pin.modelSha256)
    ? { cli: { version: pin.cli.version, contractSha256: pin.cli.contractSha256 }, modelSha256: pin.modelSha256 } : undefined
  const waived = empty()
  for (const mode of modes) {
    const groups = doc[mode]
    if (!record(groups)) throw Error("Coverage baseline " + source + " has no " + mode + " section")
    for (const [family, members] of Object.entries(groups)) {
      if (!Array.isArray(members)) throw Error("Invalid coverage baseline family " + family)
      for (const id of members) {
        if (!text(id) || waived.get(mode)!.has(id)) throw Error("Invalid or repeated " + mode + " waiver " + String(id))
        waived.get(mode)!.add(id)
      }
    }
  }
  return { waived, producer }
}

const credentialShape = /[\w.-]{0,50}?(?:access|auth|api|credential|creds|key|passw(?:or)?d|secret|token)(?:[ \t\w.-]{0,20})[\s'"]{0,3}(?:=|>|:{1,3}=|\|\||:|=>|\?=|,)[`'"\s=]{0,5}([\w.=-]{10,150}|[a-z0-9][a-z0-9+/]{11,}={0,3})(?:[`'"\s;]|\\[nr]|$)/gi

function entropy(value: string) {
  const counts = new Map<string, number>()
  for (const ch of value) counts.set(ch, (counts.get(ch) ?? 0) + 1)
  return -[...counts.values()].reduce((sum, n) => sum + n / value.length * Math.log2(n / value.length), 0)
}

export function credentialLike(text: string) {
  return [...text.matchAll(credentialShape)].filter(match => entropy(match[1]!) >= 3.5).map(match => match[0].trim())
}

export function writeBaseline(facts: Facts, waived: Map<Mode, Set<string>>) {
  const doc: Record<string, unknown> = { format: "norn-ui-coverage-baseline/1", producer: facts.producer }
  for (const mode of modes) {
    const groups: Record<string, string[]> = {}
    for (const id of [...waived.get(mode)!].sort()) (groups[facts.cap.get(id) ?? "unknown"] ??= []).push(id)
    doc[mode] = Object.fromEntries(Object.entries(groups).sort(([a], [b]) => a.localeCompare(b)))
  }
  const written = JSON.stringify(doc, null, 2) + "\n"
  const shaped = credentialLike(written)
  if (shaped.length) throw Error("The baseline would trip the generic-api-key secret rule: " + shaped.slice(0, 3).join(" | "))
  return written
}

export function readEvidence(raw: string, source: string): Receipt[] {
  const doc: unknown = JSON.parse(raw)
  if (!record(doc) || doc.format !== "norn-ui-act-evidence/1" || !Array.isArray(doc.receipts)) throw Error("Invalid act evidence " + source)
  return doc.receipts.map(entry => {
    if (!record(entry) || !text(entry.action) || !text(entry.surface) || !text(entry.run) || !text(entry.at) ||
        !["committed", "refused"].includes(String(entry.outcome)) || !/^sha256:[a-f0-9]{64}$/.test(String(entry.receipt)))
      throw Error("Invalid act receipt in " + source)
    return { action: entry.action, surface: entry.surface, outcome: String(entry.outcome), receipt: String(entry.receipt), run: entry.run, at: entry.at }
  })
}

export function coverage(facts: Facts) {
  const families = new Set(facts.cap.values())
  const how = new Map<Mode, Map<string, How>>(modes.map(mode => [mode, new Map()]))
  const mark = (mode: Mode, c: string, by: How) => { if (!how.get(mode)!.has(c) || by === "derived") how.get(mode)!.set(c, by) }
  for (const [s, c, mode] of facts.covers) if (facts.live.has(s))
    for (const [id, f] of facts.cap) if (id === c || f === c) mark(mode, id, "declared")
  const rendered = (s: string) => new Set(facts.renders.filter(([r]) => r === s).map(([, k]) => k))
  for (const [s, f] of facts.renderer) if (facts.live.has(s)) {
    const kinds = rendered(s)
    for (const [c, family] of facts.cap) if (family === f && facts.part.filter(([owner]) => owner === c).every(([, , k]) => kinds.has(k)))
      mark("render", c, "derived")
  }
  for (const [s, k] of facts.renders) if (facts.live.has(s))
    for (const [c, kind] of facts.valueKind) if (kind === k) mark("render", c, "derived")
  for (const r of facts.receipt) if (r.outcome === "committed" && facts.cap.has("action:" + r.action)) mark("act", "action:" + r.action, "receipt")
  const needed = new Set(facts.need.map(([c, m]) => m + " " + c))
  const diagnostics: Diagnostic[] = []
  for (const [c, mode] of facts.need)
    if (!how.get(mode)!.has(c) && !facts.waived.get(mode)!.has(c)) diagnostics.push({ rule: "ui.coverage.missing", mode, subject: c })
  for (const mode of modes) for (const c of facts.waived.get(mode)!) {
    if (how.get(mode)!.has(c)) diagnostics.push({ rule: "ui.coverage.stale_waiver", mode, subject: c, detail: "now covered (" + how.get(mode)!.get(c) + ")" })
    else if (!needed.has(mode + " " + c)) diagnostics.push({ rule: "ui.coverage.stale_waiver", mode, subject: c, detail: "no such capability" })
  }
  for (const [s, c, mode] of facts.covers) {
    if (!facts.cap.has(c) && !families.has(c)) diagnostics.push({ rule: "ui.coverage.unknown_cap", mode, subject: c, detail: s })
    if (!facts.binding.has(s)) diagnostics.push({ rule: "ui.coverage.unknown_cap", mode, subject: c, detail: "unknown surface " + s })
  }
  const kinds = new Set(facts.valueKind.values())
  for (const [s, f] of facts.renderer) if (!families.has(f)) diagnostics.push({ rule: "ui.coverage.unknown_cap", mode: "render", subject: f, detail: s })
  for (const [s, k] of facts.renders) if (!kinds.has(k)) diagnostics.push({ rule: "ui.coverage.unknown_cap", mode: "render", subject: valueFamily + "/" + k, detail: s })
  for (const r of facts.receipt) if (!facts.cap.has("action:" + r.action)) diagnostics.push({ rule: "ui.coverage.unknown_cap", mode: "act", subject: "action:" + r.action, detail: r.surface })
  const anyRendered = new Set(facts.renders.map(([, k]) => k))
  for (const [, item, k] of facts.part) if (kinds.has(k) && !anyRendered.has(k)) diagnostics.push({ rule: "ui.coverage.kind_unrendered", subject: item, detail: k })
  return { how, diagnostics }
}

export const failing = new Set(["ui.coverage.missing", "ui.coverage.stale_waiver", "ui.coverage.unknown_cap"])

export function summary(facts: Facts, how: Map<Mode, Map<string, How>>, diagnostics: Diagnostic[]) {
  const group = (f: string) => f.startsWith("model.") || f.startsWith("engine.") ? f : f.split(".")[0]!
  const needs = new Map<string, Set<Mode>>()
  for (const [c, m] of facts.need) (needs.get(c) ?? needs.set(c, new Set()).get(c)!).add(m)
  type Row = { caps: number; families: Set<string>; cells: Record<Mode, { need: number; derived: number; declared: number; receipt: number; waived: number }> }
  const rows = new Map<string, Row>()
  for (const [c, f] of facts.cap) {
    const g = group(f)
    const row = rows.get(g) ?? { caps: 0, families: new Set(), cells: Object.fromEntries(modes.map(m => [m, { need: 0, derived: 0, declared: 0, receipt: 0, waived: 0 }])) as Row["cells"] }
    row.caps++; row.families.add(f)
    for (const m of needs.get(c) ?? []) {
      const cell = row.cells[m]; cell.need++
      const by = how.get(m)!.get(c)
      if (by) cell[by]++
      else if (facts.waived.get(m)!.has(c)) cell.waived++
    }
    rows.set(g, row)
  }
  const cell = (c: Row["cells"][Mode], mode: Mode) => !c.need ? "–" :
    mode === "render" ? `${c.derived + c.declared}/${c.need} (${c.derived} derived, ${c.declared} declared), ${c.waived} waived`
    : mode === "act" ? `${c.receipt}/${c.need}, ${c.waived} waived` : `${c.declared}/${c.need}, ${c.waived} waived`
  const lines = ["| Family | Caps | Render | Act (receipts) | Author |", "|---|---|---|---|---|"]
  const total: Row = { caps: 0, families: new Set(), cells: Object.fromEntries(modes.map(m => [m, { need: 0, derived: 0, declared: 0, receipt: 0, waived: 0 }])) as Row["cells"] }
  for (const [g, row] of [...rows].sort(([a], [b]) => a.localeCompare(b))) {
    const label = g === "ir" || g === "wire" ? `${g} (${row.families.size} enums)` : g
    lines.push(`| ${label} | ${row.caps} | ${cell(row.cells.render, "render")} | ${cell(row.cells.act, "act")} | ${cell(row.cells.author, "author")} |`)
    total.caps += row.caps
    for (const m of modes) for (const k of ["need", "derived", "declared", "receipt", "waived"] as const) total.cells[m][k] += row.cells[m][k]
  }
  lines.push(`| **Total** | ${total.caps} | ${cell(total.cells.render, "render")} | ${cell(total.cells.act, "act")} | ${cell(total.cells.author, "author")} |`)
  const count = (rule: string) => diagnostics.filter(d => d.rule === rule).length
  const live = [...facts.binding.keys()].filter(id => facts.live.has(id)).length
  lines.push("", `Surfaces: ${facts.binding.size} bindings (${live} live), ${new Set(facts.renderer.map(([s]) => s)).size} generic renderers, ` +
    `${facts.covers.length} declared covers, ${facts.receipt.length} act receipts. Diagnostics: missing ${count("ui.coverage.missing")}, ` +
    `stale_waiver ${count("ui.coverage.stale_waiver")}, unknown_cap ${count("ui.coverage.unknown_cap")}, kind_unrendered ${count("ui.coverage.kind_unrendered")} (advisory).`)
  return lines.join("\n")
}

function git(args: string[], cwd: string) {
  const result = Bun.spawnSync(["git", ...args], { cwd, stdout: "pipe", stderr: "pipe" })
  return result.exitCode === 0 ? result.stdout.toString() : undefined
}

export function baseWaivers(path: string, refs: string[]) {
  const cwd = dirname(path)
  const candidates = refs.filter(r => git(["rev-parse", "--verify", "--quiet", r + "^{commit}"], cwd) !== undefined).map(ref => {
    const base = git(["merge-base", "HEAD", ref], cwd)?.trim()
    if (!base) throw Error("No merge base with " + ref)
    const raw = git(["show", base + ":./" + relative(cwd, path)], cwd)
    const recorded = raw === undefined ? undefined : readBaseline(raw, ref + ":" + relative(cwd, path))
    return { ref, base, waived: recorded?.producer ? recorded.waived : undefined, unpinned: !!recorded && !recorded.producer }
  })
  const chosen = candidates.find(c => c.waived !== undefined) ?? candidates.find(c => c.unpinned) ?? candidates[0]
  if (!chosen) throw Error("No coverage base resolves: " + refs.join(", "))
  return chosen
}

async function loadSurfaces(path: string): Promise<Surfaces> {
  if (path.endsWith(".json")) {
    const doc: unknown = JSON.parse(readFileSync(path, "utf8"))
    if (!record(doc) || doc.format !== "norn-ui-surfaces/1") throw Error("Invalid surface manifest " + path)
    return doc as unknown as Surfaces
  }
  const module = await import(path) as { coverageSurfaces?: () => Surfaces }
  if (typeof module.coverageSurfaces !== "function") throw Error("Surface module exports no coverageSurfaces: " + path)
  return module.coverageSurfaces()
}

export function readConfig(path: string): CoverageConfig {
  const raw: unknown = JSON.parse(readFileSync(path, "utf8"))
  if (!record(raw) || raw.format !== "norn-ui-coverage/1" || !text(raw.model) || !text(raw.openapi) || !text(raw.surfaces) || !text(raw.baseline) ||
      !Array.isArray(raw.sources) || !raw.sources.length || !raw.sources.every(text) ||
      (raw.schemas !== undefined && !text(raw.schemas)) || (raw.act !== undefined && !text(raw.act)) ||
      (raw.base !== undefined && !(Array.isArray(raw.base) && raw.base.every(text))))
    throw Error("Invalid coverage config " + path)
  const at = (p: string) => resolve(dirname(path), p)
  return { model: at(raw.model), openapi: at(raw.openapi), schemas: raw.schemas === undefined ? undefined : at(raw.schemas as string), surfaces: at(raw.surfaces),
    sources: (raw.sources as string[]).map(at), baseline: at(raw.baseline), act: raw.act === undefined ? undefined : at(raw.act as string),
    base: (raw.base as string[] | undefined) ?? ["origin/main"] }
}

const sourceFile = /\.(contract|openui|tsx|jsx|vue|svelte)$/

function uiSources(paths: string[]) {
  const files = paths.flatMap(path => statSync(path).isDirectory()
    ? readdirSync(path, { recursive: true, encoding: "utf8" }).filter(f => sourceFile.test(f)).map(f => join(path, f)) : [path])
  if (!files.length) throw Error("No UI sources in " + paths.join(", "))
  return files.map(file => readFileSync(file, "utf8")).join("\n")
}

export function collect(config: CoverageConfig, surfaces: Surfaces, waived: Map<Mode, Set<string>>): Facts {
  const facts: Facts = { cap: new Map(), need: [], valueKind: new Map(), part: [], binding: new Map(), live: new Set(),
    covers: [], renderer: [], renders: [], receipt: [], waived, producer: { cli: { version: null, contractSha256: "" }, modelSha256: "" } }
  const add = (id: string, family: string) => {
    const known = facts.cap.get(id)
    if (known !== undefined && known !== family) throw Error("Capability " + id + " in two families")
    if (known !== undefined) return
    facts.cap.set(id, family)
    facts.need.push([id, "render"])
    if (family === "model.action") facts.need.push([id, "act"])
    if (family.startsWith("ir.")) facts.need.push([id, "author"])
    if (family === valueFamily) facts.valueKind.set(id, id.slice(id.indexOf("/") + 1))
  }
  engineFacts(JSON.parse(readFileSync(config.openapi, "utf8")), config.schemas, add)
  modelFacts(JSON.parse(cli(["compile", "."], config.model)), add, (owner, item, k) => facts.part.push([owner, item, k]))
  facts.producer = { cli: { version: JSON.parse(cli(["version", "--json"], config.model)), contractSha256: digest(cli(["openapi"], config.model)) },
    modelSha256: modelDigest(facts) }
  const source = uiSources(config.sources)
  for (const binding of surfaces.bindings) {
    if (!text(binding.id) || !text(binding.name) || facts.binding.has(binding.id) || !Array.isArray(binding.surfaces) || !Array.isArray(binding.covers))
      throw Error("Invalid surface binding " + String(binding.id))
    facts.binding.set(binding.id, binding)
    const reachable = binding.surfaces.some(s => s !== "preview") && new RegExp("\\b" + binding.name + "\\(").test(source)
    if (reachable) facts.live.add(binding.id)
    for (const cover of binding.covers) {
      if (!text(cover.cap) || (cover.mode !== "render" && cover.mode !== "author")) throw Error("Invalid cover on " + binding.id + "; act is proven only by receipts")
      facts.covers.push([binding.id, cover.cap, cover.mode])
    }
  }
  for (const renderer of surfaces.renderers) {
    if (!facts.binding.has(renderer.binding)) throw Error("Renderer on unknown binding " + renderer.binding)
    for (const f of renderer.families) facts.renderer.push([renderer.binding, f])
    for (const k of renderer.kinds) facts.renders.push([renderer.binding, k])
  }
  if (config.act) facts.receipt = readEvidence(readFileSync(config.act, "utf8"), config.act)
  return facts
}

export function checkCoverage(config: CoverageConfig, surfaces: Surfaces, options: { write?: boolean; create?: boolean; base?: string | undefined } = {}) {
  const refs = options.base ? [options.base] : process.env.NORN_COVERAGE_BASE ? [process.env.NORN_COVERAGE_BASE] : config.base
  const present = existsSync(config.baseline)
  if (!present && !options.create && !options.write) throw Error("Missing coverage baseline " + config.baseline + "; run coverage-admission.ts once to generate it")
  const recorded = present ? readBaseline(readFileSync(config.baseline, "utf8"), config.baseline) : undefined
  const facts = collect(config, surfaces, recorded?.waived ?? empty())
  const written = !!options.write || !present
  if (recorded && !recorded.producer && !written) throw Error(relative(process.cwd(), config.baseline) + " has no producer pin; regenerate it with --write.")
  const pinned = !!recorded?.producer && recorded.producer.cli.contractSha256 === facts.producer.cli.contractSha256 &&
    JSON.stringify(recorded.producer.cli.version) === JSON.stringify(facts.producer.cli.version)
  if (recorded?.producer && !written && recorded.producer.modelSha256 !== facts.producer.modelSha256) throw Error(pinned
    ? "The installed model changed since " + relative(process.cwd(), config.baseline) + " was written; rerun coverage-admission.ts --write and commit the baseline."
    : "The norn CLI on PATH (contract " + facts.producer.cli.contractSha256.slice(0, 19) + ") is not the one that produced " + relative(process.cwd(), config.baseline) +
      " (contract " + recorded.producer!.cli.contractSha256.slice(0, 19) + ") and compiles different model facts. Use the pinned CLI, or regenerate with --write using a CLI built from this commit.")
  if (written) {
    const gaps = empty()
    for (const d of coverage({ ...facts, waived: empty() }).diagnostics) if (d.rule === "ui.coverage.missing" && d.mode) gaps.get(d.mode)!.add(d.subject)
    writeFileSync(config.baseline, writeBaseline(facts, gaps))
    facts.waived = gaps
  }
  const { how, diagnostics } = coverage(facts)
  const base = baseWaivers(config.baseline, refs)
  if (base.waived) for (const mode of modes) for (const id of facts.waived.get(mode)!) if (!base.waived.get(mode)!.has(id))
    diagnostics.push({ rule: "ui.coverage.missing", mode, subject: id, detail: "waiver added since " + base.ref })
  const failures = diagnostics.filter(d => failing.has(d.rule))
  return { facts, how, diagnostics, failures, written, base, pinned: written || pinned, summary: summary(facts, how, diagnostics) }
}

export async function admitCoverage(configPath: string, options: { write?: boolean; create?: boolean; base?: string | undefined } = {}) {
  const config = readConfig(configPath)
  return checkCoverage(config, await loadSurfaces(config.surfaces), options)
}

export function declaredCovers(result: ReturnType<typeof checkCoverage>) {
  return result.facts.covers.map(([s, c, m]) => `${m} ${c} <- ${s} (declared${result.facts.live.has(s) ? "" : ", dead surface"})`)
}

export async function checkUiCoverage(args: string[] = []) {
  const flag = (name: string) => { const i = args.indexOf(name); return i < 0 ? undefined : args[i + 1] }
  const config = resolve(flag("--config") ?? join(import.meta.dir, "../ui-coverage.json"))
  const result = await admitCoverage(config, { write: args.includes("--write"), create: true, base: flag("--base") })
  console.log(result.summary)
  if (args.includes("--declared")) console.log(declaredCovers(result).join("\n"))
  if (result.written) console.log("Wrote " + relative(process.cwd(), readConfig(config).baseline))
  if (!result.pinned) console.log("The norn CLI differs from the baseline's pinned CLI but compiles identical model facts.")
  console.log("Baseline compared with " + result.base.ref + " @ " + result.base.base.slice(0, 12) + (result.base.waived ? "" : result.base.unpinned ? " (baseline there predates the producer pin)" : " (no baseline there yet)"))
  for (const d of result.failures.slice(0, 40)) console.error(d.rule + (d.mode ? " [" + d.mode + "] " : " ") + d.subject + (d.detail ? " (" + d.detail + ")" : ""))
  if (result.failures.length > 40) console.error("… " + (result.failures.length - 40) + " more")
  if (result.failures.length) {
    console.error("UI coverage failed: " + result.failures.length + " diagnostics. Cover the capability, or run with --write to shrink the baseline.")
    process.exit(1)
  }
  console.log("UI coverage checks passed.")
}

if (import.meta.main) await checkUiCoverage(process.argv.slice(2))
