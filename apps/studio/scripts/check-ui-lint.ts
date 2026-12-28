import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs"
import { basename, dirname, join, relative, resolve } from "node:path"

export type UiPolicy = {
  contracts: string
  forma: string
  iconPrefix: string
  helpers: string[]
  drawing: string[]
  content: string[]
  brandMarks: string[]
  markDirs: string[]
  sharedStyles: string[]
  directional: { helper: string, logical: string[], physical: string[] }
  budget: string
}
export type UiTally = { px: number, styles: number }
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
  return Object.values(counts).reduce((t, c) => ({ px: t.px + c.px, styles: t.styles + c.styles }), { px: 0, styles: 0 })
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
      if (/^\s*svg(?:\s|$)/.test(text) && !policy.drawing.includes(component))
        errors.push(`${at}: svg outside the drawing allowlist (${component || "top level"})`)
      for (const s of literals(text)) {
        if (/^symbol:/.test(s)) errors.push(`${at}: raw "${s}" bypasses ${policy.helpers.join("/")}`)
        if (IMAGE_ASSET.test(s) && !brands.has(s) && !/^\s*font\s/.test(text)) errors.push(`${at}: image asset "${s}" is not in brandMarks`)
        if (HEX.test(s)) errors.push(`${at}: raw hex colour "${s}"`)
        if (RAW_COLOR.test(s)) errors.push(`${at}: raw colour function "${s}"`)
        if (/\burl\(/.test(s)) errors.push(`${at}: url() asset reference`)
        if (physical.has(s)) errors.push(`${at}: physical "${s}" icon outside ${policy.directional.helper}; use a logical name`)
      }
      for (const m of text.matchAll(/\bglyph\(\s*"([^"]*)"/g))
        if (logical.has(m[1]!)) errors.push(`${at}: directional "${m[1]}" must use ${policy.directional.helper}(name, dir)`)
      for (const m of text.matchAll(new RegExp(`\\b${policy.directional.helper}\\(\\s*"([^"]*)"`, "g")))
        if (!logical.has(m[1]!)) errors.push(`${at}: "${m[1]}" is not a directional name (${policy.directional.logical.join(", ")})`)
      const image = element(text, "image")
      if (image !== undefined && !policy.content.includes(component))
        for (const leaf of leaves(image))
          if (!helper.test(leaf) && !(leaf.startsWith("\"") && brands.has(leaf.slice(1, -1))))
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
  return errors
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

export function readBudget(text: string): UiTally {
  const json = JSON.parse(text) as Partial<UiBudget> & UiCounts
  return json.total && typeof json.total.px === "number" ? json.total : total(json as UiCounts)
}

export function checkBudget(counts: UiCounts, allowed: UiTally, base: UiTally | undefined): string[] {
  const errors: string[] = []
  const actual = total(counts)
  for (const key of ["px", "styles"] as const) {
    const label = key === "px" ? "literal px sizes" : "private style blocks"
    if (base && allowed[key] > base[key]) errors.push(`${label}: budget ${allowed[key]} grew from ${base[key]} at base`)
    if (actual[key] > allowed[key]) errors.push(`${label}: ${actual[key]} across the app exceed the budget of ${allowed[key]}`)
  }
  return errors
}

export function checkUiLint(args: string[] = []) {
  const flag = (name: string) => { const i = args.indexOf(name); return i < 0 ? undefined : args[i + 1] }
  const policyPath = resolve(flag("--policy") ?? join(import.meta.dir, "../ui-policy.json"))
  const root = dirname(policyPath)
  const policy = JSON.parse(readFileSync(policyPath, "utf8")) as UiPolicy
  const budgetPath = resolve(root, policy.budget)
  const counts = countContracts(resolve(root, policy.contracts), policy.sharedStyles)
  const write = args.includes("--write")
  const allowed = write ? total(counts) : readBudget(readFileSync(budgetPath, "utf8"))
  const top = git(["rev-parse", "--show-toplevel"], root)!.trim()
  const base = resolveBase(root, flag("--base"))
  const prior = git(["show", `${base}:${relative(top, budgetPath)}`], root)
  const errors = [...lintContracts(policy, root), ...checkBudget(counts, allowed, prior ? readBudget(prior) : undefined)]
  if (write && !errors.length) writeFileSync(budgetPath, `{\n  "total": ${JSON.stringify(allowed)},\n  "files": {\n` +
    Object.entries(counts).map(([f, c]) => `    ${JSON.stringify(f)}: ${JSON.stringify(c)}`).join(",\n") + "\n  }\n}\n")
  if (errors.length) {
    for (const e of errors) console.error(e)
    process.exit(1)
  }
  const sum = total(counts)
  console.log(`ui lint: ${Object.keys(counts).length} contracts, ${sum.px}/${allowed.px} literal px sizes, ${sum.styles}/${allowed.styles} private style blocks`)
}

if (import.meta.main) checkUiLint(process.argv.slice(2))
