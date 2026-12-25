import { existsSync, readFileSync, readdirSync } from "node:fs"
import { basename, extname, join, relative, resolve } from "node:path"
import { colorKeys, isFixedColor, namedColors, outermost } from "./studio-ui-colors.ts"
import { planStrings } from "./studio-ui-plan.ts"

export const tokenWaiver = "--allow-unverified-ui-tokens"
export type UiRuntime = { revision: string, colors: string[], variables: string[] }
export type ImagePolicy = { brandMarks: string[], evidenceImages: string[], brandRasters: Record<string, string[]> }
export type Forma = { tokens: ReadonlyMap<string, string>, icons: ReadonlySet<string>, colors: ReadonlySet<string>, variables: ReadonlyMap<string, string> }
export type TokenRules = { forma: Forma, runtime: UiRuntime, images: ImagePolicy }
export type TokenFinding = { file: string, line: number, literal: string, message: string }

const RASTER = /(?:(?:https?:)?\/\/)?(?:[\w@.-]+\/)*[\w@.-]+\.(?:png|jpe?g|webp|gif|avif|bmp|ico)(?![\w-])/gi
const INLINE_IMAGE = /data:image\/(?!svg\+xml[,;](?!base64))[\w.+-]*/gi
const COLOR_PROPERTY = /(?:^|-)(?:color|background|fill|stroke|border|outline|shadow)$|^(?:border|outline)-|-color$/
const NAME_PROPERTY = /^(?:-webkit-)?(?:font|animation|transition|grid|counter|container|view-transition|will-change|quotes|src|unicode)(?:-|$)/
const COLOR_WORD = /(?<![\w#.-])[a-z]+(?![\w(.-])/gi
const TOKEN_PROPERTY = /^(?:box-shadow|text-shadow|border(?:-[a-z]+)*-radius|font|font-family)$/
const KEYWORDS = /^(?:0|none|inherit|initial|unset|revert|revert-layer|!important)$/
const ICON_SLOT = /Rail|Nav|Dock|Bar$|Pill|Chip|Tool|Composer|Switcher|Picker|Space|Pin|Tab|Applet|Menu|IconControl|IconAction|IconSmall|IconLarge|IconMicro/
const ICON_BINDING = /\b(?:glyph|glyphDir|iconSource)\(|\bicon\s*[=:]/

export function parseForma(text: string): Forma {
  const tokens = new Map<string, string>(), icons = new Set<string>()
  let section = ""
  for (const [index, raw] of text.split("\n").entries()) {
    if (/^\S/.test(raw)) { section = raw.trim(); continue }
    const line = raw.trim()
    if (!line || line.startsWith("//") || (section !== "theme" && section !== "icons")) continue
    const row = /^([A-Za-z][\w.-]*)(?:\s*:\s*[\w-]+)?\s*=\s*(\S.*?)(?:\s{2,}pair=.*)?$/.exec(line)
    if (!row) throw Error(`app.forma:${index + 1}: unreadable token row: ${line}`)
    const [, name, value] = row as unknown as [string, string, string]
    if (tokens.has(name) || icons.has(name)) throw Error(`app.forma:${index + 1}: duplicate token ${name}`)
    if (section === "theme") tokens.set(name, value)
    else if (name.startsWith("icon.")) icons.add(name)
    else throw Error(`app.forma:${index + 1}: ${name} is not an icon token`)
  }
  if (!tokens.size || !icons.size) throw Error("app.forma declares no theme or icon tokens")
  const variables = new Map([...tokens].map(([name, value]) => [variableName(name), value]))
  return { tokens, icons, variables, colors: new Set([...tokens.values()].flatMap(colorKeys).map(use => use.key)) }
}

const variableName = (token: string) => "--x-" + token.replace(/[^A-Za-z0-9_-]/g, "-")
const TYPE_PART = /-(?:size|family|style|(?:style-)?(?:weight|leading))$/
const lineOf = (text: string, index: number) => text.slice(0, index).split("\n").length
const literals = (line: string) => Array.from(line.matchAll(/"((?:[^"\\]|\\.)*)"|`((?:[^`\\]|\\.)*)`/g), match => match[1] ?? match[2]!.replace(/\$\{[^}]*\}/g, " "))

function variables(file: string, text: string, rules: TokenRules, generated: boolean): TokenFinding[] {
  const tokens = rules.forma.variables, runtime = new Set(rules.runtime.variables)
  const known = (name: string) => tokens.has(name) || runtime.has(name) || (name.startsWith("--x-type-") && tokens.has(name.replace(TYPE_PART, "")))
    || (generated && (/^--x(?:i\d+|-s\d+|-param-f[0-9a-f]{8}-[\w-]+)$/.test(name) || (name.startsWith("--xm-") && tokens.has("--x-" + name.slice(5)))))
  return Array.from(text.matchAll(/var\(\s*(--[\w-]*)/g)).flatMap(match => {
    const name = match[1]!
    const canonical = "--x" + name.slice(1)
    return known(name) ? [] : [{ file, line: lineOf(text, match.index), literal: `var(${name})`,
      message: "is not declared by app.forma or the Exact runtime" + (tokens.has(canonical) ? `. Use var(${canonical})` : "") }]
  })
}

const rawColor = (file: string, line: number, literal: string): TokenFinding =>
  ({ file, line, literal, message: "is a raw colour outside app.forma" })

function colors(file: string, text: string): TokenFinding[] {
  return outermost(colorKeys(text)).map(use => rawColor(file, lineOf(text, use.index), use.literal))
}

const named = (value: string) => (value.replace(/url\([^)]*\)|"[^"]*"|'[^']*'/gi, " ").match(COLOR_WORD) ?? []).filter(word => namedColors.has(word.toLowerCase()))
const drawn = (text: string) => Array.from(text.matchAll(/\b(?:fill|stroke|color|stop-color|flood-color|lighting-color)\s*[=:]\s*["']?\s*([a-z]+)/gi)).filter(match => namedColors.has(match[1]!.toLowerCase()))

function images(file: string, line: number, text: string, component: string, slot: boolean, policy: ImagePolicy): TokenFinding[] {
  const refuse = (literal: string, message: string) => ({ file, line, literal, message })
  return [
    ...Array.from(text.matchAll(INLINE_IMAGE), match => refuse(match[0], "is an inline image. Use an icon.* token from app.forma")),
    ...Array.from(text.matchAll(RASTER), match => match[0]).flatMap(asset => {
      const brand = policy.brandRasters[asset]
      if (brand) return !ICON_BINDING.test(text) && brand.includes(component) ? []
        : [refuse(asset, `is a raster brand mark outside its declared components. Use an icon.* token from app.forma`)]
      if (!policy.evidenceImages.includes(asset)) return [refuse(asset, "is an undeclared raster image. Use an icon.* token from app.forma")]
      return slot ? [refuse(asset, "is an evidence image in an icon slot. Use an icon.* token from app.forma")] : []
    }),
  ]
}

export function checkContract(file: string, text: string, rules: TokenRules): TokenFinding[] {
  const { forma } = rules
  const family = new RegExp(`(?<![\\w@./$-])(?:${[...new Set([...forma.tokens.keys()].filter(name => name.includes(".")).map(name => name.split(".")[0]))].join("|")})\\.[A-Za-z][\\w.]*[\\w]`, "g")
  const found = [...colors(file, text), ...variables(file, text, rules, false)]
  let component = ""
  const parents: { indent: number, slot: boolean }[] = []
  for (const [index, line] of text.split("\n").entries()) {
    const at = { file, line: index + 1 }
    if (/^\S/.test(line)) component = /^(?:component|fn|style) (\w+)/.exec(line)?.[1] ?? ""
    const indent = line.search(/\S/)
    if (indent < 0) continue
    while (parents.length && parents.at(-1)!.indent >= indent) parents.pop()
    const slot = ICON_BINDING.test(line) || ICON_SLOT.test(component) || ICON_SLOT.test(/\bclass=(\w+)/.exec(line)?.[1] ?? "") || parents.at(-1)?.slot === true
    parents.push({ indent, slot })
    found.push(...images(file, index + 1, line, component, slot, rules.images))
    for (const literal of literals(line)) {
      for (const [token] of literal.matchAll(family))
        if (!forma.tokens.has(token)) found.push({ ...at, literal: token, message: "is not a token declared by app.forma" })
      for (const [, name] of literal.matchAll(/^symbol:icon\.([\w-]+)$/g))
        if (!forma.icons.has("icon." + name)) found.push({ ...at, literal, message: "is not an icon declared by app.forma" })
    }
    for (const [, name] of line.matchAll(/\bglyph\(\s*"([^"]*)"\s*\)/g))
      if (!forma.icons.has("icon." + name)) found.push({ ...at, literal: `glyph("${name}")`, message: "is not an icon declared by app.forma" })
    for (const [, property, value] of line.matchAll(/(?<![\w-])([a-z][a-z-]*)=(\([^=].*?\)(?=\s|$)|"[^"]*")/g))
      for (const literal of literals(value!)) {
        if (COLOR_PROPERTY.test(property!) || /gradient\(/.test(literal))
          found.push(...named(literal).map(word => rawColor(file, index + 1, word)))
        if (/^(?:box-shadow|text-shadow)$/.test(property!) && /\d/.test(literal))
          found.push({ ...at, literal, message: `is a custom ${property} outside app.forma` })
        if (/^font(?:-family)?$/.test(property!) && /[\s,/]/.test(literal))
          found.push({ ...at, literal, message: `is a custom ${property} outside app.forma` })
      }
  }
  return found
}

type Declaration = { index: number, property: string, value: string }
function declarations(text: string): Declaration[] {
  const css = text.replace(/\/\*[\s\S]*?\*\//g, comment => comment.replace(/[^\n]/g, " "))
  const out: Declaration[] = []
  let start = 0, depth = 0, quote = ""
  const flush = (end: number) => {
    const [, lead, property, value] = /^(\s*)([\w-]+)\s*:\s*([\s\S]*)$/.exec(css.slice(start, end)) ?? []
    if (property) out.push({ index: start + lead!.length, property: property.toLowerCase(), value: value!.trim() })
  }
  for (let i = 0; i < css.length; i++) {
    const char = css[i]!
    if (quote) { if (char === "\\") i++; else if (char === quote) quote = "" }
    else if (char === "\"" || char === "'") quote = char
    else if (char === "(") depth++
    else if (char === ")") depth = Math.max(0, depth - 1)
    else if (depth === 0 && char === "{") start = i + 1
    else if (depth === 0 && (char === ";" || char === "}")) { flush(i); start = i + 1 }
  }
  flush(css.length)
  return out
}

const plain = (value: string) => value.replace(/\s*!important$/, "").replace(/\s+/g, " ")

export function checkStylesheet(file: string, text: string, rules: TokenRules): TokenFinding[] {
  const found: TokenFinding[] = []
  for (const { index, property, value } of declarations(text)) {
    const line = lineOf(text, index)
    const at = { file, line }
    const token = rules.forma.variables.get(property)
    if (token !== undefined) {
      if (plain(value) !== plain(token)) found.push({ ...at, literal: `${property}: ${value}`, message: "changes a token owned by app.forma" })
      continue
    }
    if (property.startsWith("--")) {
      found.push({ ...at, literal: property, message: "is not declared by app.forma or the Exact runtime" })
    }
    const painted = value.replace(/url\(\s*["']?#[^)]*\)/gi, "")
    found.push(...colors(file, painted).map(use => ({ ...use, line: line + use.line - 1 })),
      ...variables(file, value, rules, false).map(use => ({ ...use, line: line + use.line - 1 })),
      ...images(file, line, value, "", true, rules.images))
    if (!NAME_PROPERTY.test(property)) found.push(...named(painted).map(word => rawColor(file, line, word)))
    if (/data:image\/svg/i.test(value)) found.push(...drawn(value).map(match => rawColor(file, line, match[1]!)))
    if (TOKEN_PROPERTY.test(property)) {
      const rest = value.replace(/var\(\s*--[\w-]+\s*\)/g, " ").split(/[\s,/]+/).filter(part => part && !KEYWORDS.test(part))
      if (rest.length) found.push({ ...at, literal: `${property}: ${value}`, message: "bypasses the app.forma token for this property" })
    }
  }
  for (const match of text.matchAll(/@import\s+[^;]+/g)) found.push({ file, line: lineOf(text, match.index), literal: match[0], message: "loads a stylesheet that this check cannot read" })
  return found
}

export function checkVector(file: string, text: string, rules: TokenRules): TokenFinding[] {
  const painted = text.replace(/url\(\s*["']?#[^)]*\)|(?:xlink:)?href=(["'])#.*?\1/gi, match => " ".repeat(match.length))
  return [...colors(file, painted), ...variables(file, text, rules, false),
    ...text.split("\n").flatMap((line, index) => images(file, index + 1, line, "", true, rules.images)),
    ...drawn(text).map(match => rawColor(file, lineOf(text, match.index), match[1]!)),
  ]
}

export function checkSource(file: string, text: string, rules: TokenRules): TokenFinding[] {
  return [...colors(file, text).filter(use => !/^#\d{3,4}$/.test(use.literal)), ...variables(file, text, rules, false),
    ...text.split("\n").flatMap((line, index) => /\bicon\b/i.test(line) || /data:image/i.test(line)
      ? images(file, index + 1, line, "", true, rules.images) : [])]
}

function checkCompiled(file: string, text: string, rules: TokenRules, exact: boolean): TokenFinding[] {
  const known = new Set([...rules.forma.colors, ...(exact ? rules.runtime.colors : [])])
  const script = /\.m?js$/.test(file)
  const code = (use: ReturnType<typeof colorKeys>[number]) => /^#.{3,4}$/.test(use.literal) || (!isFixedColor(use) && !/^[\w-]+\([\w\s.,%/#()+*-]*\d[\w\s.,%/#()+*-]*\)$/.test(use.literal))
  const uses = outermost(colorKeys(text).filter(use => !known.has(use.key) && !(script && code(use))))
  return uses.map(use => rawColor(file, file.endsWith(".plan") ? 1 : lineOf(text, use.index), use.literal))
}

function compiledNames(file: string, text: string): TokenFinding[] {
  const styles = file.endsWith(".html") ? Array.from(text.matchAll(/(<style\b[^>]*>)([\s\S]*?)<\/style>|(\sstyle=)(?:"([^"]*)"|'([^']*)')/gi), match =>
    ({ css: match[2] ?? match[4] ?? match[5]!, start: match.index + (match[1] ?? match[3] + "\"").length })) : [{ css: text, start: 0 }]
  return [...styles.flatMap(({ css, start }) => declarations(css).filter(({ property }) => !NAME_PROPERTY.test(property))
    .flatMap(({ value, index }) => named(value).map(word => rawColor(file, lineOf(text, start + index), word)))),
    ...drawn(text.replace(/<style\b[\s\S]*?<\/style>|\sstyle=(?:"[^"]*"|'[^']*')/gi, block => block.replace(/[^\n]/g, " "))).filter(() => file.endsWith(".html"))
      .map(match => rawColor(file, lineOf(text, match.index), match[1]!))]
}

function compiledImages(file: string, text: string, policy: ImagePolicy): TokenFinding[] {
  const external = /^(?:https?:)?\/\//, script = /\.m?js$/.test(file)
  return [...Array.from(text.matchAll(INLINE_IMAGE)), ...Array.from(text.matchAll(RASTER)).filter(([asset]) =>
    external.test(asset) || (!script && !declared(asset.replace(/^(?:\.{1,2}\/|work\/)+/, ""), policy)))]
    .map(match => ({ file, line: lineOf(text, match.index), literal: match[0], message: "is an undeclared raster image. Use an icon.* token from app.forma" }))
}

function walk(root: string): string[] {
  if (!existsSync(root)) return []
  return readdirSync(root, { recursive: true, withFileTypes: true }).filter(entry => entry.isFile())
    .map(entry => relative(root, join(entry.parentPath, entry.name)).replaceAll("\\", "/"))
    .filter(name => !/(?:^|\/)(?:node_modules|dist|target)\//.test(name)).sort()
}

const unhashed = (name: string) => name.replace(/-[\w-]{8}(?=\.[a-z0-9]+$)/i, "")
const declared = (name: string, policy: ImagePolicy) =>
  [...policy.brandMarks, ...policy.evidenceImages].some(asset => asset === name || asset === unhashed(name))

export function checkAuthored(root: string, rules: TokenRules): TokenFinding[] {
  const marks = new Set([...rules.images.brandMarks, ...rules.images.evidenceImages].map(asset => basename(asset)))
  return ["exact", "packs", "src", "public"].flatMap(folder => walk(join(root, folder)).flatMap(name => {
    const file = folder + "/" + name
    const text = () => readFileSync(join(root, file), "utf8")
    switch (extname(name)) {
      case ".contract": return checkContract(file, text(), rules)
      case ".css": return checkStylesheet(file, text(), rules)
      case ".svg": return marks.has(basename(name)) ? [] : checkVector(file, text(), rules)
      case ".html": return checkVector(file, text(), rules)
      case ".ts": case ".tsx": case ".json": return checkSource(file, text(), rules)
      default: return []
    }
  }))
}

export function checkPackaged(web: string, rules: TokenRules): TokenFinding[] {
  const root = resolve(web)
  return walk(root).filter(name => !name.split("/").some(part => /^\.(?:exact|gen)(?:$|-)/.test(part))).flatMap(file => {
    const path = join(root, file)
    const kind = extname(file)
    if (/^\.(?:png|jpe?g|webp|gif|avif|bmp|ico)$/i.test(kind))
      return declared(file, rules.images) ? [] : [{ file, line: 1, literal: basename(file), message: "is an undeclared raster image. Use an icon.* token from app.forma" }]
    if (kind === ".svg") return declared(file, rules.images) ? [] : checkVector(file, readFileSync(path, "utf8"), rules)
    if (kind === ".plan") {
      const text = planStrings(readFileSync(path)).join("\n")
      const assets = [...text.matchAll(RASTER)].map(match => match[0]).filter(asset => !declared(asset, rules.images))
      return [...checkCompiled(file, text, rules, false), ...[...assets, ...Array.from(text.matchAll(INLINE_IMAGE), match => match[0])]
        .map(literal => ({ file, line: 1, literal, message: "is an undeclared raster image. Use an icon.* token from app.forma" }))]
    }
    if (kind === ".css") {
      const text = readFileSync(path, "utf8")
      return /^style-[\w-]+\.css$/.test(file)
        ? [...checkCompiled(file, text, rules, true), ...compiledNames(file, text), ...variables(file, text, rules, true), ...compiledImages(file, text, rules.images)] : checkStylesheet(file, text, rules)
    }
    if (kind === ".html") {
      const text = readFileSync(path, "utf8")
      return [...checkCompiled(file, text, rules, true), ...compiledNames(file, text), ...variables(file, text, rules, true), ...compiledImages(file, text, rules.images)]
    }
    if (kind !== ".js" && kind !== ".mjs") return []
    const text = readFileSync(path, "utf8")
    return [...checkCompiled(file, text, rules, true), ...compiledImages(file, text, rules.images)]
  })
}

export function admitTokens(findings: TokenFinding[], allowUnverifiedUiTokens = false, warn: (text: string) => void = console.error) {
  if (!findings.length) return
  const report = findings.slice(0, 100).map(({ file, line, literal, message }) => `${file}:${line}: ${literal.slice(0, 120)} ${message}`).join("\n")
  const count = `${findings.length} unverified UI ${findings.length === 1 ? "token" : "tokens"}`
  if (!allowUnverifiedUiTokens)
    throw Error(`${count}. Declare the value in exact/app.forma and use its token.\n${report}\nTo ship an audited exception, pass ${tokenWaiver}.`)
  warn(`WARNING: ${tokenWaiver} accepted ${count}.\n${report}`)
}
