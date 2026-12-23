import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs"
import { basename, dirname, join, relative, resolve } from "node:path"
import ts from "typescript"

export type UiPolicy = {
  contracts: string
  forma: string
  iconPrefix: string
  helpers: string[]
  drawing: string[]
  content: string[]
  brandMarks: string[]
  markDirs: string[]
  appMarks?: { dir: string, component: string }
  sharedStyles: string[]
  directional: { helper: string, logical: string[], physical: string[] }
  budget: string
  locale?: LocalePolicy
}
export type UiTally = Record<string, number>
export type UiCounts = Record<string, UiTally>
export type UiBudget = { total: UiTally, files: UiCounts }

const IMAGE_ASSET = /\.(?:svg|png|jpe?g|gif|webp|avif|ico)\b/i
const HEX = /(?<![\w&])#(?:[0-9a-f]{3,4}|[0-9a-f]{6}|[0-9a-f]{8})(?![\w-])/i
const RAW_COLOR = /\b(?:rgba?|hsla?|oklch|oklab|hwb)\(/
const EDGE_ICON = /[\u2190-\u21ff\u2303-\u23ff\u25a0-\u25ff\u2600-\u27bf\u2900-\u297f\u2b00-\u2bff\u00d7\u2715\u2716\u2717\u2718]/
const SOLE_ICON = /^[+\u2212]$/
const LENGTH_PROP = /(?<![\w-])(?:width|height|min-width|max-width|min-height|max-height|font-size|gap|row-gap|column-gap|padding(?:-[a-z]+)*|margin(?:-[a-z]+)*|border(?:-[a-z]+)*-radius|border-radius|border(?:-[a-z]+)*-width|top|left|right|bottom|inset(?:-[a-z]+)*|flex-basis|outline-offset|outline-width|letter-spacing|text-indent)=\(?-?(\d+(?:\.\d+)?)(?![\w.%])/g
const PX = /(?<![\w.])-?(\d+(?:\.\d+)?)px\b/g

function scanExpr(src: string, at: number): string {
  let i = at, depth = 0, quote = ""
  for (; i < src.length; i++) {
    const c = src[i]!
    if (quote) {
      if (c === "\\") i++
      else if (c === quote) { quote = ""; if (depth === 0) return src.slice(at, i + 1) }
      continue
    }
    if (c === "\"" || c === "`") quote = c
    else if (c === "(" || c === "[" || c === "{") depth++
    else if (c === ")" || c === "]" || c === "}") { depth--; if (depth === 0 && src[i + 1] !== "(" && src[i + 1] !== ".") return src.slice(at, i + 1) }
    else if (depth === 0 && /\s/.test(c)) return src.slice(at, i)
  }
  return src.slice(at)
}

function strip(expr: string): string {
  let e = expr.trim()
  while (e.startsWith("(") && scanExpr(e, 0) === e) e = e.slice(1, -1).trim()
  return e
}

function topLevel(expr: string, char: string): number[] {
  const out: number[] = []
  let depth = 0, quote = ""
  for (let i = 0; i < expr.length; i++) {
    const c = expr[i]!
    if (quote) { if (c === "\\") i++; else if (c === quote) quote = ""; continue }
    if (c === "\"" || c === "`") quote = c
    else if ("([{".includes(c)) depth++
    else if (")]}".includes(c)) depth--
    else if (depth === 0 && c === char) out.push(i)
  }
  return out
}

function leaves(expr: string): string[] {
  const e = strip(expr)
  const q = topLevel(e, "?")[0]
  if (q === undefined) return [e]
  let depth = 0, quote = "", nested = 0
  for (let i = q + 1; i < e.length; i++) {
    const c = e[i]!
    if (quote) { if (c === "\\") i++; else if (c === quote) quote = ""; continue }
    if (c === "\"" || c === "`") quote = c
    else if ("([{".includes(c)) depth++
    else if (")]}".includes(c)) depth--
    else if (depth === 0 && c === "?") nested++
    else if (depth === 0 && c === ":") {
      if (nested === 0) return [...leaves(e.slice(q + 1, i)), ...leaves(e.slice(i + 1))]
      nested--
    }
  }
  return [e]
}

function literals(expr: string): string[] {
  const out: string[] = []
  for (const m of expr.matchAll(/"((?:[^"\\]|\\.)*)"|`((?:[^`\\]|\\.)*)`/g)) {
    if (m[1] !== undefined) out.push(m[1])
    else out.push(m[2]!.replace(/\$\{[^}]*\}/g, "x"))
  }
  return out
}

function rendered(expr: string): string {
  const e = strip(expr)
  const cuts = topLevel(e, "+")
  const parts = [-1, ...cuts].map((at, i) => strip(e.slice(at + 1, cuts[i] ?? e.length)))
  return parts.map(p => /^"(?:[^"\\]|\\.)*"$|^`(?:[^`\\]|\\.)*`$/.test(p) ? literals(p)[0]! : "x").join("")
}

function element(line: string, name: string): string | undefined {
  const m = new RegExp(`^(\\s*)${name}\\s+`).exec(line)
  return m ? scanExpr(line, m[0].length) : undefined
}

function lines(file: string): { text: string, component: string }[] {
  let component = ""
  return readFileSync(file, "utf8").split("\n").map(text => {
    if (/^\S/.test(text)) component = /^component (\w+)/.exec(text)?.[1] ?? ""
    return { text, component }
  })
}

function iconTokens(forma: string, prefix: string, errors: string[]): Set<string> {
  const tokens = new Set<string>()
  const body = readFileSync(forma, "utf8").split(/^icons\s*$/m)[1] ?? ""
  for (const raw of body.split("\n")) {
    if (/^\S/.test(raw)) break
    const line = raw.trim()
    if (!line) continue
    const m = /^icon\.([a-z][\w-]*)\s*=\s*(.+)$/.exec(line)
    if (!m) { errors.push(`${basename(forma)}: unreadable icon row: ${line}`); continue }
    tokens.add(m[1]!)
    const lucide = new RegExp(`^icon\\(svg "${prefix}[a-z0-9-]+\\.svg"\\)$`).test(m[2]!)
    if (!lucide && !/^icon\.[a-z][\w-]*$/.test(m[2]!))
      errors.push(`${basename(forma)}: icon.${m[1]} must be icon(svg "${prefix}<name>.svg") or an alias of another icon token`)
  }
  return tokens
}

export function countContracts(dir: string, sharedStyles: string[]): UiCounts {
  const counts: UiCounts = {}
  for (const file of readdirSync(dir).filter(f => f.endsWith(".contract")).sort()) {
    const src = readFileSync(join(dir, file), "utf8")
    let px = 0
    for (const line of src.split("\n")) {
      for (const m of line.matchAll(LENGTH_PROP)) if (Number(m[1]) !== 0) px++
      for (const s of literals(line)) for (const m of s.matchAll(PX)) if (Number(m[1]) !== 0) px++
    }
    counts[file] = { px, styles: sharedStyles.includes(file) ? 0 : src.match(/^style \w+/gm)?.length ?? 0 }
  }
  return counts
}

export function total(counts: UiCounts): UiTally {
  const sum: UiTally = {}
  for (const c of Object.values(counts)) for (const [k, v] of Object.entries(c)) sum[k] = (sum[k] ?? 0) + v
  return sum
}

export function clashingIds(dir: string): string[] {
  const fixed = new Map<string, string>(), derived: { component: string, prop: string, suffix: string }[] = []
  const files = readdirSync(dir).filter(f => f.endsWith(".contract")).sort().map(f => ({ f, rows: lines(join(dir, f)) }))
  for (const { f, rows } of files) for (const [n, { text, component }] of rows.entries()) {
    for (const m of text.matchAll(/\bid="([^"]+)"/g)) fixed.set(m[1]!, `${f}:${n + 1}`)
    for (const m of text.matchAll(/\bid=`\$\{(\w+)\}([^`$]+)`/g)) derived.push({ component, prop: m[1]!, suffix: m[2]! })
  }
  return files.flatMap(({ f, rows }) => rows.flatMap(({ text }, n) => derived.flatMap(({ component, prop, suffix }) => {
    const given = new RegExp(`^\\s*${component}\\(`).test(text) ? new RegExp(`[(,]\\s*${prop}="([^"]+)"`).exec(text)?.[1] : undefined
    const at = given && fixed.get(given + suffix)
    return at ? [`${f}:${n + 1}: ${component} makes the id "${given}${suffix}", which ${at} already uses`] : []
  })))
}

export function lintContracts(policy: UiPolicy, root: string): string[] {
  const errors: string[] = []
  const dir = resolve(root, policy.contracts)
  const tokens = iconTokens(resolve(root, policy.forma), policy.iconPrefix, errors)
  const helpers = [...policy.helpers, policy.directional.helper]
  const helper = new RegExp(`^(?:${helpers.join("|")})\\(`)
  const definition = new RegExp(`^fn (?:${helpers.join("|")})\\(`)
  const physical = new Set(policy.directional.physical)
  const logical = new Set(policy.directional.logical)
  const brands = new Set(policy.brandMarks)
  for (const markDir of policy.markDirs) {
    const path = resolve(root, markDir)
    if (!existsSync(path)) continue
    for (const f of readdirSync(path))
      if (![...brands].some(b => basename(b) === f)) errors.push(`${markDir}/${f}: image asset is not in brandMarks`)
  }
  const drawn = new Set(policy.appMarks ? readdirSync(resolve(root, policy.appMarks.dir)).map(f => "assets/app-" + f) : [])
  const shown = new Set<string>()
  for (const f of readdirSync(dir).sort()) {
    const path = join(dir, f)
    if (f.endsWith(".ts")) {
      for (const [n, text] of readFileSync(path, "utf8").split("\n").entries())
        for (const m of text.matchAll(/["'`]symbol:([a-z][\w.-]*)["'`]/g))
          if (!tokens.has(m[1]!) || physical.has(m[1]!)) errors.push(`${f}:${n + 1}: symbol:${m[1]} is not a declared non-directional icon token`)
      continue
    }
    if (!f.endsWith(".contract")) continue
    for (const [n, { text, component }] of lines(path).entries()) {
      const at = `${f}:${n + 1}`
      if (definition.test(text)) continue
      const image = element(text, "image")
      const marks = component === policy.appMarks?.component && image !== undefined ? drawn : new Set<string>()
      if (/^\s*svg(?:\s|$)/.test(text) && !policy.drawing.includes(component))
        errors.push(`${at}: svg outside the drawing allowlist (${component || "top level"})`)
      for (const s of literals(text)) {
        if (/^symbol:/.test(s)) errors.push(`${at}: raw "${s}" bypasses ${policy.helpers.join("/")}`)
        if (marks.has(s)) shown.add(s)
        else if (drawn.has(s)) errors.push(`${at}: app icon "${s}" outside ${policy.appMarks?.component}`)
        else if (IMAGE_ASSET.test(s) && !brands.has(s) && !/^\s*font\s/.test(text)) errors.push(`${at}: image asset "${s}" is not in brandMarks`)
        if (HEX.test(s)) errors.push(`${at}: raw hex colour "${s}"`)
        if (RAW_COLOR.test(s)) errors.push(`${at}: raw colour function "${s}"`)
        if (/\burl\(/.test(s)) errors.push(`${at}: url() asset reference`)
        if (physical.has(s)) errors.push(`${at}: physical "${s}" icon outside ${policy.directional.helper}; use a logical name`)
      }
      for (const m of text.matchAll(/\bglyph\(\s*"([^"]*)"/g))
        if (logical.has(m[1]!)) errors.push(`${at}: directional "${m[1]}" must use ${policy.directional.helper}(name, dir)`)
        else if (!tokens.has(m[1]!)) errors.push(`${at}: no icon is named "${m[1]}"`)
      for (const m of text.matchAll(new RegExp(`\\b${policy.directional.helper}\\(\\s*"([^"]*)"`, "g")))
        if (!logical.has(m[1]!)) errors.push(`${at}: "${m[1]}" is not a directional name (${policy.directional.logical.join(", ")})`)
      if (image !== undefined && !policy.content.includes(component))
        for (const leaf of leaves(image))
          if (!helper.test(leaf) && !(leaf.startsWith("\"") && (brands.has(leaf.slice(1, -1)) || marks.has(leaf.slice(1, -1)))))
            errors.push(`${at}: image source ${leaf} must go through ${helpers.join("/")} or be a brand mark`)
      const label = element(text, "text")
      if (label !== undefined)
        for (const s of leaves(label).map(rendered)) {
          const t = s.trim()
          if (t && (SOLE_ICON.test(t) || EDGE_ICON.test(t[0]!) || EDGE_ICON.test(t.at(-1)!) || [...t].every(c => EDGE_ICON.test(c) || /\s/.test(c))))
            errors.push(`${at}: text "${s}" uses a character as an icon`)
        }
    }
  }
  for (const mark of drawn) if (!shown.has(mark)) errors.push(`${policy.appMarks?.dir}/${mark.slice(11)}: not shown by ${policy.appMarks?.component}`)
  return errors
}

export type LocalePolicy = {
  messages: string
  areas: Record<string, string>
  table: string
  identical: string[]
  textTags: string[]
  textProps: string[]
  typescript: string[]
  skipTypescript: string[]
}
export type LocaleFinding = { category: "text" | "missingArabic" | "identicalArabic" | "tsText", file: string, line: number, value: string }
export type TextBinding = { file: string, component: string, line: number, kind: "literal" | "key" | "data" | "mixed" | "identifier", literals: string[] }
export type LocaleReport = { findings: LocaleFinding[], unused: string[], bindings: TextBinding[] }

const KEYWORDS = new Set(["if", "else", "for", "match", "case", "let", "view", "props", "state", "derive", "action", "resource", "fn", "style", "use", "component", "shape", "test", "expect", "task", "return", "emit", "await", "set", "on"])
const WORDY = /\p{L}/u
const SLOT = /^@[a-z][\w.]*$/

export function readMessages(file: string, table: string): Record<string, string> {
  const src = readFileSync(file, "utf8")
  const open = src.indexOf(`const ${table} = {`)
  if (open < 0) throw Error(`No ${table} table in ${file}`)
  const start = src.indexOf("{", open)
  const end = src.indexOf("\n}\n", start)
  return Function(`return ${src.slice(start, end + 2)}`)() as Record<string, string>
}

const slots = (text: string) => [...text.matchAll(/\{([a-z]+)\}/g)].map(m => m[1]!).sort().join()

type Leaf = { kind: "literal" | "key" | "name" | "fn" | "data", value: string, parts?: string[] }

function splitTop(expr: string, sep: string): string[] {
  const cuts = topLevel(expr, sep)
  return [-1, ...cuts].map((at, i) => expr.slice(at + 1, cuts[i] ?? expr.length))
}

function textLeaves(expr: string): Leaf[] {
  const e = strip(expr)
  if (!e) return []
  const m = /^match\s/.exec(e)
  if (m) {
    const open = e.indexOf("{", m[0].length)
    const body = e.slice(open + 1, e.lastIndexOf("}"))
    return splitTop(body, ",").flatMap(c => { const at = c.indexOf("=>"); return at < 0 ? [] : textLeaves(c.slice(at + 2)) })
  }
  const branches = leaves(e)
  if (branches.length > 1 || branches[0] !== e) return branches.flatMap(textLeaves)
  const parts = splitTop(e, "+").map(p => p.trim()).filter(p => !p.startsWith("+"))
  if (parts.length > 1) return parts.flatMap(textLeaves)
  if (/^"(?:[^"\\]|\\.)*"$/.test(e)) return [{ kind: "literal", value: JSON.parse(e) as string }]
  if (/^`(?:[^`\\]|\\.)*`$/.test(e)) {
    const inner = [...e.slice(1, -1).matchAll(/\$\{((?:[^{}]|\{[^{}]*\})*)\}/g)].flatMap(x => textLeaves(x[1]!))
    const parts = e.slice(1, -1).split(/\$\{(?:[^{}]|\{[^{}]*\})*\}/g)
    return [{ kind: "literal", value: parts.join(""), parts }, ...inner]
  }
  const call = /^([A-Za-z_]\w*)\(/.exec(e)
  if (call && scanExpr(e, 0) === e) {
    if (call[1] === "t") { const key = /^t\(\s*"((?:[^"\\]|\\.)*)"/.exec(e); return key ? [{ kind: "key", value: JSON.parse(`"${key[1]}"`) as string }] : [{ kind: "data", value: e }] }
    return [{ kind: "fn", value: call[1]! }]
  }
  const name = /^([A-Za-z_]\w*)(?:\.[A-Za-z_]\w*)*$/.exec(e)
  if (name && !["true", "false", "none"].includes(name[1]!)) return [{ kind: "name", value: name[1]! }]
  return [{ kind: "data", value: e }]
}

export function identifierLines(source: string): Set<number> {
  const out = new Set<number>()
  let depth = Infinity
  for (const [i, line] of source.split("\n").entries()) {
    const at = line.search(/\S/)
    if (at < 0) continue
    if (at <= depth) depth = Infinity
    if (at > depth) out.add(i + 1)
    if (/^\s*button\b.*\bpress=(?:useLanguage|language)\(/.test(line)) depth = at
  }
  return out
}

function attributes(line: string, from: number): [string, string][] {
  const out: [string, string][] = []
  let i = from
  while (i < line.length) {
    while (line[i] === " ") i++
    const m = /^([A-Za-z-][\w-]*)=/.exec(line.slice(i))
    if (!m) { const skip = scanExpr(line, i); i += Math.max(skip.length, 1); continue }
    const expr = scanExpr(line, i + m[0].length)
    out.push([m[1]!, expr])
    i += m[0].length + expr.length
  }
  return out
}

type Unit = { file: string, kind: "component" | "fn", name: string, start: number, lines: string[], props: Map<string, string | undefined>, vars: Map<string, { line: number, expr: string }[]>, actions: { name: string, params: string[], start: number, end: number }[] }

function units(dir: string): Unit[] {
  const out: Unit[] = []
  for (const file of readdirSync(dir).filter(f => f.endsWith(".contract")).sort()) {
    let unit: Unit | undefined
    for (const [n, line] of readFileSync(join(dir, file), "utf8").split("\n").entries()) {
      if (/^\S/.test(line)) {
        const head = /^(component|fn) (\w+)/.exec(line)
        unit = head ? { file, kind: head[1] as Unit["kind"], name: head[2]!, start: n, lines: [], props: new Map(), vars: new Map(), actions: [] } : undefined
        if (unit) out.push(unit)
      }
      unit?.lines.push(line)
    }
  }
  for (const u of out) {
    if (u.kind !== "component") continue
    let section = ""
    for (const [i, line] of u.lines.entries()) {
      const top = /^  (\w+)/.exec(line)?.[1]
      if (top) section = top
      const open = u.actions.at(-1)
      if (top && open && open.end < 0) open.end = u.start + i
      const action = /^  action (\w+)(?:\((.*)\))?/.exec(line)
      if (action) u.actions.push({ name: action[1]!, params: (action[2] ?? "").split(",").map(p => p.split(":")[0]!.trim()), start: u.start + i + 1, end: -1 })
      const prop = /^    ([a-zA-Z_]\w*)\s*:\s*[^=]+?(?:=\s*(.+))?$/.exec(line)
      if (section === "props" && prop) u.props.set(prop[1]!, prop[2])
      const v = /^  (?:derive|state|let) ([a-zA-Z_]\w*)(?:\s*:\s*[^=]+)?\s*=\s*(.+)$/.exec(line)
      const assign = /^\s{4,}([a-zA-Z_]\w*) = (.+)$/.exec(line)
      const at = v ?? (section === "action" ? assign : null)
      if (at) {
        const list = u.vars.get(at[1]!) ?? []
        list.push({ line: u.start + i + 1, expr: at[2]! })
        u.vars.set(at[1]!, list)
      }
    }
  }
  return out
}

export function lintLocale(policy: UiPolicy & { locale: LocalePolicy }, root: string): LocaleReport {
  const locale = policy.locale
  const messages = readMessages(resolve(root, locale.messages), locale.table)
  const all = units(resolve(root, policy.contracts))
  const byName = new Map(all.map(u => [u.name, u]))
  const textProps = new Map<string, Set<string>>()
  const textVars = new Map<string, Set<string>>()
  const textFns = new Set<string>()
  const textArgs = new Map<string, Set<string>>()
  let passed = false
  const findings = new Map<string, LocaleFinding>()
  const keys = new Map<string, { file: string, line: number }>()
  const textTags = new Set(locale.textTags)
  const contracts = resolve(root, policy.contracts)
  const identifiers = new Map([...new Set(all.map(u => u.file))].map(file => [file, identifierLines(readFileSync(join(contracts, file), "utf8"))]))
  const textAttrs = new Set(locale.textProps)
  const add = (set: Map<string, Set<string>>, unit: string, name: string) => {
    const s = set.get(unit) ?? new Set<string>()
    if (s.has(name)) return false
    set.set(unit, s.add(name))
    return true
  }
  const visit = (u: Unit, line: number, expr: string, collect: boolean): boolean => {
    if (identifiers.get(u.file)!.has(line)) return false
    let changed = false
    for (const leaf of textLeaves(expr)) {
      if (leaf.kind === "literal" && collect && WORDY.test(leaf.value) && !SLOT.test(leaf.value))
        findings.set(`${u.file}:${line}:${leaf.value}`, { category: "text", file: u.file, line, value: leaf.value })
      else if (leaf.kind === "key" && collect && !SLOT.test(leaf.value) && !keys.has(leaf.value)) keys.set(leaf.value, { file: u.file, line })
      else if (leaf.kind === "fn" && byName.get(leaf.value)?.kind === "fn" && !textFns.has(leaf.value)) { textFns.add(leaf.value); changed = true }
      else if (leaf.kind === "name" && u.props.has(leaf.value)) changed = add(textProps, u.name, leaf.value) || changed
      else if (leaf.kind === "name" && u.vars.has(leaf.value)) changed = add(textVars, u.name, leaf.value) || changed
      else if (leaf.kind === "name") {
        const action = u.actions.find(a => a.start < line && (a.end < 0 || line <= a.end) && a.params.includes(leaf.value))
        if (action) changed = add(textArgs, `${u.name}.${action.name}`, String(action.params.indexOf(leaf.value))) || changed
      }
    }
    return changed
  }
  const positions = (u: Unit): [number, string][] => {
    const out: [number, string][] = []
    if (u.kind === "fn") {
      const body = u.lines.join("\n")
      const at = body.indexOf("=", body.indexOf(")"))
      out.push([u.start + 1, body.slice(at + 1).replace(/\n\s*/g, " ")])
      return out
    }
    for (const [i, line] of u.lines.entries()) {
      const n = u.start + i + 1
      const invoke = /^\s+([A-Z]\w*)\((.*)\)\s*$/.exec(line)
      if (invoke) {
        const wanted = textProps.get(invoke[1]!)
        for (const arg of splitTop(invoke[2]!, ",")) {
          const m = /^\s*([a-zA-Z_]\w*)=(.*)$/s.exec(arg)
          if (m && wanted?.has(m[1]!)) out.push([n, m[2]!])
          for (const at of m ? textArgs.get(`${u.name}.${m[2]!.trim()}`) ?? [] : []) passed = add(textArgs, `${invoke[1]!}.${m![1]!}`, at) || passed
        }
        continue
      }
      const call = /^\s+([a-z]\w*)\((.*)\)\s*$/.exec(line)
      if (call) for (const at of textArgs.get(`${u.name}.${call[1]!}`) ?? []) { const arg = splitTop(call[2]!, ",")[Number(at)]; if (arg) out.push([n, arg]) }
      const tag = /^(\s+)([a-z][\w-]*)\b/.exec(line)
      if (!tag || KEYWORDS.has(tag[2]!) || /^\s+[a-z][\w-]*\s*=/.test(line)) continue
      let rest = tag[0].length
      if (textTags.has(tag[2]!)) {
        while (line[rest] === " ") rest++
        const positional = scanExpr(line, rest)
        if (!/^[A-Za-z-][\w-]*=/.test(positional)) { out.push([n, positional]); rest += positional.length }
      }
      for (const [name, expr] of attributes(line, rest)) if (textAttrs.has(name)) out.push([n, expr])
    }
    for (const name of textProps.get(u.name) ?? []) { const d = u.props.get(name); if (d) out.push([u.start + 1, d]) }
    for (const name of textVars.get(u.name) ?? []) for (const v of u.vars.get(name) ?? []) out.push([v.line, v.expr])
    return out
  }
  for (let changed = true; changed;) {
    changed = false
    for (const u of all) if (u.kind === "component" || textFns.has(u.name)) for (const [n, e] of positions(u)) changed = visit(u, n, e, false) || changed
    changed = passed || changed
    passed = false
  }
  for (const u of all) if (u.kind === "component" || textFns.has(u.name)) for (const [n, e] of positions(u)) visit(u, n, e, true)
  for (const u of all) for (const [i, line] of u.lines.entries())
    for (const m of line.matchAll(/\bt\(\s*"((?:[^"\\]|\\.)*)"/g)) { const k = JSON.parse(`"${m[1]}"`) as string; if (!SLOT.test(k) && !keys.has(k)) keys.set(k, { file: u.file, line: u.start + i + 1 }) }
  const same = new Set(locale.identical)
  for (const [key, at] of keys) {
    const ar = messages[key]
    if (!ar?.trim() || slots(ar) !== slots(key)) findings.set(`missing:${key}`, { category: "missingArabic", ...at, value: key })
    else if (ar.trim() === key.trim() && !same.has(key)) findings.set(`same:${key}`, { category: "identicalArabic", ...at, value: key })
  }
  const areas = Object.fromEntries(Object.entries(locale.areas).map(([file, table]) => [file, readMessages(resolve(root, table), locale.table)]))
  for (const [file, table] of Object.entries(areas)) for (const [key, ar] of Object.entries(table)) {
    const at = { file: locale.areas[file]!, line: 1, value: key }
    if (!ar.trim() || slots(ar) !== slots(key)) findings.set(`missing:${file}:${key}`, { category: "missingArabic", ...at })
    else if (ar.trim() === key.trim() && !same.has(key)) findings.set(`same:${file}:${key}`, { category: "identicalArabic", ...at })
  }
  for (const f of typescriptText(policy, root, messages, areas)) findings.set(`${f.file}:${f.line}:${f.value}`, f)
  const calls = new Map<string, [Unit, string][]>()
  for (const u of all) for (const line of u.lines) {
    const invoke = /^\s+([A-Z]\w*)\((.*)\)\s*$/.exec(line)
    for (const arg of invoke ? splitTop(invoke[2]!, ",") : []) {
      const m = /^\s*([a-zA-Z_]\w*)=(.*)$/s.exec(arg)
      if (m) calls.set(`${invoke![1]}.${m[1]}`, [...calls.get(`${invoke![1]}.${m[1]}`) ?? [], [u, m[2]!]])
    }
  }
  const sources = (u: Unit, leaf: Leaf): [Unit, string][] => {
    const target = leaf.kind === "fn" ? byName.get(leaf.value) : undefined
    if (target?.kind === "fn") return positions(target).map(([, e]) => [target, e])
    if (leaf.kind !== "name") return []
    const defaults = u.props.get(leaf.value)
    return [...(u.vars.get(leaf.value) ?? []).map((v): [Unit, string] => [u, v.expr]),
      ...defaults ? [[u, defaults] as [Unit, string]] : [], ...u.props.has(leaf.value) ? calls.get(`${u.name}.${leaf.value}`) ?? [] : []]
  }
  const reach = (u: Unit, expr: string, out: Set<string>, seen: Set<string>) => {
    for (const leaf of textLeaves(expr)) {
      if (leaf.kind === "literal") { for (const part of leaf.parts ?? [leaf.value]) if (WORDY.test(part) && !SLOT.test(part)) out.add(part.trim()); continue }
      const id = `${u.name}.${leaf.kind}.${leaf.value}`
      if (seen.has(id)) continue
      seen.add(id)
      for (const [owner, e] of sources(u, leaf)) reach(owner, e, out, seen)
    }
    return out
  }
  const bindings = all.filter(u => u.kind === "component").flatMap(u => u.lines.flatMap((text, i): TextBinding[] => {
    const at = /^\s+text\s+/.exec(text)
    const expr = at ? scanExpr(text, at[0].length) : ""
    if (!at || /^[A-Za-z-][\w-]*=/.test(expr)) return []
    const line = u.start + i + 1, found = textLeaves(expr), literals = [...reach(u, expr, new Set(), new Set())].sort()
    const bound = found.some(l => l.kind !== "literal" && l.kind !== "key")
    const kind = identifiers.get(u.file)!.has(line) ? "identifier" : bound ? literals.length ? "mixed" : "data"
      : found.some(l => l.kind === "key") && !literals.length ? "key" : "literal"
    return [{ file: u.file, component: u.name, line, kind, literals: kind === "mixed" ? literals : [] }]
  }))
  return { findings: [...findings.values()], unused: Object.keys(messages).filter(k => !keys.has(k)), bindings }
}

function typescriptText(policy: UiPolicy & { locale: LocalePolicy }, root: string, messages: Record<string, string>, areas: Record<string, Record<string, string>>): LocaleFinding[] {
  const out: LocaleFinding[] = []
  const skipCalls = new Set(["Error", "TypeError", "RangeError", "includes", "startsWith", "endsWith", "has", "get", "indexOf", "split", "replace", "replaceAll", "match", "test", "localeCompare", "delete", "lastIndexOf", "querySelector", "getByTestId"])
  for (const dir of policy.locale.typescript) {
    const path = resolve(root, dir)
    for (const file of readdirSync(path).filter(f => f.endsWith(".ts") && !policy.locale.skipTypescript.some(s => f.endsWith(s))).sort()) {
      const sf = ts.createSourceFile(file, readFileSync(join(path, file), "utf8"), ts.ScriptTarget.Latest, true)
      const localized = new Set<string>()
      const table = areas[`${dir}/${file}`] ?? messages
      const shapes = new Set(Object.keys(table).map(key => key.replace(/\{[a-z]+\}/g, "{}")))
      const said = (text: string) => Object.hasOwn(table, text) || shapes.has(text)
      const known = (text: string) => said(text) || text.split(" · ").every(part => ["", "{}"].includes(part) || said(part) || part.split(/(?<=[.}]) (?=[A-Z])/).every(line => line === "{}" || said(line)))
      const scan = (node: ts.Node) => {
        if (ts.isObjectLiteralExpression(node) && node.properties.some(p => p.name && ts.isIdentifier(p.name) && p.name.text === "ar"))
          for (const p of node.properties) if (ts.isPropertyAssignment(p) && ts.isIdentifier(p.initializer)) localized.add(p.initializer.text)
        ts.forEachChild(node, scan)
      }
      scan(sf)
      const uses = new Map<string, ts.Identifier[]>()
      const collect = (node: ts.Node) => {
        if (ts.isIdentifier(node)) uses.set(node.text, [...uses.get(node.text) ?? [], node])
        ts.forEachChild(node, collect)
      }
      collect(sf)
      const diagnostic = (node: ts.Node): boolean => {
        for (let n: ts.Node = node; n.parent; n = n.parent)
          if (ts.isThrowStatement(n.parent) || ts.isCallExpression(n.parent) && n.parent.expression.kind === ts.SyntaxKind.SuperKeyword && n.parent.expression !== n) return true
        return false
      }
      const diagnostics = (name: ts.Identifier) => {
        const others = uses.get(name.text)!.filter(n => n !== name)
        return others.length > 0 && others.every(diagnostic)
      }
      const skipped = (node: ts.Node): boolean => {
        for (let n: ts.Node = node; n.parent; n = n.parent) {
          const p = n.parent
          if (ts.isThrowStatement(p) || ts.isImportDeclaration(p) || ts.isExportDeclaration(p) || ts.isCaseClause(p) && p.expression === n) return true
          if (ts.isPropertyAssignment(p) && p.name === n) return true
          if (ts.isElementAccessExpression(p) && p.argumentExpression === n) return true
          if (ts.isBinaryExpression(p) && [ts.SyntaxKind.EqualsEqualsEqualsToken, ts.SyntaxKind.ExclamationEqualsEqualsToken, ts.SyntaxKind.EqualsEqualsToken, ts.SyntaxKind.ExclamationEqualsToken].includes(p.operatorToken.kind)) return true
          if ((ts.isCallExpression(p) || ts.isNewExpression(p)) && p.expression !== n) {
            const callee = ts.isPropertyAccessExpression(p.expression) ? p.expression.name.text : ts.isIdentifier(p.expression) ? p.expression.text : ""
            if (skipCalls.has(callee) || ts.isPropertyAccessExpression(p.expression) && ts.isIdentifier(p.expression.expression) && p.expression.expression.text === "console") return true
          }
          if (ts.isObjectLiteralExpression(p) && p.properties.some(q => q.name && ts.isIdentifier(q.name) && q.name.text === "ar")) return true
          if (ts.isVariableDeclaration(p) && ts.isIdentifier(p.name) && (localized.has(p.name.text) || diagnostics(p.name))) return true
        }
        return diagnostic(node)
      }
      const joined = (node: ts.Node, known: (text: string) => boolean): boolean => {
        let top = node
        while (ts.isBinaryExpression(top.parent) && top.parent.operatorToken.kind === ts.SyntaxKind.PlusToken || ts.isParenthesizedExpression(top.parent)) top = top.parent
        if (top === node) return false
        const parts = (n: ts.Node): string => ts.isParenthesizedExpression(n) ? parts(n.expression) : ts.isBinaryExpression(n) && n.operatorToken.kind === ts.SyntaxKind.PlusToken ? parts(n.left) + parts(n.right)
          : ts.isStringLiteral(n) || ts.isNoSubstitutionTemplateLiteral(n) ? n.text : "{}"
        return known(parts(top).replace(/(?:\{\})+/g, "{}"))
      }
      const check = (node: ts.Node) => {
        let text: string | undefined, shape = ""
        if (ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) text = node.text
        else if (ts.isTemplateExpression(node)) text = [node.head.text, ...node.templateSpans.map(s => " x " + s.literal.text)].join("")
        if (ts.isTemplateExpression(node)) shape = [node.head.text, ...node.templateSpans.map(s => "{}" + s.literal.text)].join("")
        if (text !== undefined) {
          if (/[A-Za-z]{2,}[ \t]+[A-Za-z]{2,}/.test(text) && !text.includes("://") && !known(shape || text) && !joined(node, known) && !skipped(node))
            out.push({ category: "tsText", file: `${dir}/${file}`, line: sf.getLineAndCharacterOfPosition(node.getStart()).line + 1, value: text })
          if (ts.isTemplateExpression(node)) return node.templateSpans.forEach(s => check(s.expression))
          return
        }
        ts.forEachChild(node, check)
      }
      check(sf)
    }
  }
  return out
}

function git(args: string[], cwd: string): string | undefined {
  const r = Bun.spawnSync(["git", ...args], { cwd, stdout: "pipe", stderr: "pipe" })
  return r.exitCode === 0 ? r.stdout.toString() : undefined
}

export function resolveBase(cwd: string, explicit?: string): string {
  for (const ref of [explicit, process.env.UI_LINT_BASE, process.env.NORN_CI_BASE].filter(Boolean) as string[]) {
    const sha = git(["rev-parse", "--verify", `${ref}^{commit}`], cwd)?.trim()
    if (sha) return sha
    throw Error(`Unknown base ${ref}`)
  }
  for (const ref of ["oss/main", "origin/main", "main"]) {
    const sha = git(["merge-base", "HEAD", ref], cwd)?.trim()
    if (sha) return sha
  }
  throw Error("No base commit: pass --base")
}

export const LABELS: Record<string, string> = {
  px: "literal px sizes", styles: "private style blocks", text: "literal user-facing texts",
  missingArabic: "locale keys without Arabic", identicalArabic: "locale keys with Arabic identical to English", tsText: "texts assembled in TypeScript",
}

export function readBudget(text: string): UiTally {
  const json = JSON.parse(text) as { total?: UiTally } & UiCounts
  return json.total && typeof json.total.px === "number" ? json.total : total(json as UiCounts)
}

export function checkBudget(counts: UiCounts, allowed: UiTally, base: UiTally | undefined): string[] {
  const errors: string[] = []
  const actual = total(counts)
  for (const key of Object.keys(actual)) {
    const label = LABELS[key] ?? key
    if (!(key in allowed)) { errors.push(`${label}: missing from the budget`); continue }
    if (base && key in base && allowed[key]! > base[key]!) errors.push(`${label}: budget ${allowed[key]} grew from ${base[key]} at base`)
    if (actual[key]! > allowed[key]!) errors.push(`${label}: ${actual[key]} across the app exceed the budget of ${allowed[key]}`)
  }
  return errors
}

export function localeCounts(report: LocaleReport, counts: UiCounts): UiCounts {
  const out: UiCounts = Object.fromEntries(Object.entries(counts).map(([f, c]) => [f, { ...c, text: 0, missingArabic: 0, identicalArabic: 0, tsText: 0 }]))
  for (const f of report.findings) {
    const row = out[f.file] ??= { px: 0, styles: 0, text: 0, missingArabic: 0, identicalArabic: 0, tsText: 0 }
    row[f.category] = (row[f.category] ?? 0) + 1
  }
  return out
}

if (import.meta.main) {
  const args = process.argv.slice(2)
  const flag = (name: string) => { const i = args.indexOf(name); return i < 0 ? undefined : args[i + 1] }
  const policyPath = resolve(flag("--policy") ?? join(import.meta.dir, "../ui-policy.json"))
  const root = dirname(policyPath)
  const policy = JSON.parse(readFileSync(policyPath, "utf8")) as UiPolicy
  const budgetPath = resolve(root, policy.budget)
  const report = policy.locale ? lintLocale(policy as UiPolicy & { locale: LocalePolicy }, root) : undefined
  const counts = report ? localeCounts(report, countContracts(resolve(root, policy.contracts), policy.sharedStyles)) : countContracts(resolve(root, policy.contracts), policy.sharedStyles)
  const write = args.includes("--write")
  const allowed = write ? total(counts) : readBudget(readFileSync(budgetPath, "utf8"))
  const top = git(["rev-parse", "--show-toplevel"], root)!.trim()
  const base = resolveBase(root, flag("--base"))
  const prior = git(["show", `${base}:${relative(top, budgetPath)}`], root)
  const errors = [...lintContracts(policy, root), ...clashingIds(resolve(root, policy.contracts)), ...checkBudget(counts, allowed, prior ? readBudget(prior) : undefined)]
  if (write && !errors.length) writeFileSync(budgetPath, `{\n  "total": ${JSON.stringify(allowed)},\n  "files": {\n` +
    Object.entries(counts).map(([f, c]) => `    ${JSON.stringify(f)}: ${JSON.stringify(c)}`).join(",\n") + "\n  }\n}\n")
  if (errors.length) {
    for (const e of errors) console.error(e)
    process.exit(1)
  }
  const sum = total(counts)
  console.log(`ui lint: ${Object.keys(sum).map(k => `${sum[k]}/${allowed[k]} ${LABELS[k] ?? k}`).join(", ")}`)
  if (report?.unused.length) console.log(`unused locale keys (${report.unused.length}): ${report.unused.map(k => JSON.stringify(k)).join(", ")}`)
  if (args.includes("--report") && report) for (const f of report.findings) console.log(`${f.category}\t${f.file}:${f.line}\t${JSON.stringify(f.value)}`)
}
