import { Result } from "effect"
import { currentProcess } from "./runtime-process.ts"
import { readFileSync, readdirSync } from "./file-system.ts"
import { join } from "node:path"
import { TOOL_ROOT } from "./profile.ts"
import { ValidationError } from "./validation.ts"

type Token =
  | { readonly kind: "ident"; readonly value: string }
  | { readonly kind: "string"; readonly value: string }
  | { readonly kind: "punct"; readonly value: string }

function scanTokens(source: string): Token[] {
  const tokens: Token[] = []
  let i = 0
  const len = source.length
  while (i < len) {
    const ch = source[i]!
    // Whitespace
    if (/\s/.test(ch)) {
      i++
      continue
    }
    // Line comment
    if (ch === "/" && source[i + 1] === "/") {
      i += 2
      while (i < len && source[i] !== "\n") i++
      continue
    }
    // Block comment
    if (ch === "/" && source[i + 1] === "*") {
      i += 2
      while (i < len && !(source[i] === "*" && source[i + 1] === "/")) i++
      i += 2
      continue
    }
    // Single- or double-quoted string literal
    if (ch === '"' || ch === "'") {
      const quote = ch
      i++
      let value = ""
      while (i < len && source[i] !== quote) {
        if (source[i] === "\\" && i + 1 < len) {
          value += source[i + 1]!
          i += 2
        } else {
          value += source[i]!
          i++
        }
      }
      if (i < len) i++
      tokens.push({ kind: "string", value })
      continue
    }
    // Template literal (skip content including simple escapes; expressions are tokenized separately only if needed)
    if (ch === "`") {
      i++
      let depth = 0
      while (i < len) {
        if (source[i] === "\\" && i + 1 < len) {
          i += 2
        } else if (source[i] === "$" && source[i + 1] === "{") {
          depth++
          i += 2
        } else if (source[i] === "}" && depth > 0) {
          depth--
          i++
        } else if (source[i] === "`" && depth === 0) {
          i++
          break
        } else {
          i++
        }
      }
      continue
    }
    // Identifier
    if (/[A-Z_$]/i.test(ch)) {
      let end = i + 1
      while (end < len && /[\w$]/.test(source[end]!)) end++
      tokens.push({ kind: "ident", value: source.slice(i, end) })
      i = end
      continue
    }
    tokens.push({ kind: "punct", value: ch })
    i++
  }
  return tokens
}

/** Only literal codes passed to the tool's diagnostic constructor count as emissions. */
export function emittedCliCodes(source: string): Set<string> {
  const codes = new Set<string>()
  const tokens = scanTokens(source)
  for (let i = 0; i + 3 < tokens.length; i++) {
    const a = tokens[i]!
    const b = tokens[i + 1]!
    const c = tokens[i + 2]!
    const d = tokens[i + 3]!
    if (
      a.kind === "ident" && a.value === "new" &&
      b.kind === "ident" && b.value === "ProjectError" &&
      c.kind === "punct" && c.value === "(" &&
      d.kind === "string" && d.value.startsWith("cli.")
    ) {
      codes.add(d.value)
    }
  }
  return codes
}

export function toolEmissions(directory = join(TOOL_ROOT, "src")): Set<string> {
  const codes = new Set<string>()
  for (const entry of readdirSync(directory, { withFileTypes: true })) {
    const path = join(directory, entry.name)
    if (entry.isDirectory()) for (const code of toolEmissions(path)) codes.add(code)
    else if (entry.name.endsWith(".ts") && !entry.name.endsWith(".test.ts")) {
      for (const code of emittedCliCodes(readFileSync(path, "utf8"))) codes.add(code)
    }
  }
  return codes
}

export function missingCliEmissions(registered: readonly string[], emitted: ReadonlySet<string>): string[] {
  return registered.filter(code => code.startsWith("cli.") && !emitted.has(code))
}

export interface DeclaredDiagnosticCode {
  readonly code: string
  readonly tier: string
  readonly severity: string
  readonly message: string
  readonly since: string
}

function failValidation(message: string): never {
  return Result.getOrThrowWith(Result.fail(new ValidationError(message)), error => error)
}

function isRustWhitespace(ch: string): boolean {
  return ch === " " || ch === "\t" || ch === "\n" || ch === "\r"
}

function isRustIdentStart(ch: string): boolean {
  const code = ch.charCodeAt(0)
  return (code >= 65 && code <= 90) || (code >= 97 && code <= 122) || code === 95
}

function isRustIdentPart(ch: string): boolean {
  const code = ch.charCodeAt(0)
  return isRustIdentStart(ch) || (code >= 48 && code <= 57)
}

function scanRustTokens(source: string): Token[] {
  const tokens: Token[] = []
  let i = 0
  const len = source.length
  while (i < len) {
    const ch = source[i]
    if (ch === undefined || isRustWhitespace(ch)) {
      i++
      continue
    }
    if (ch === "/" && source[i + 1] === "/") {
      i += 2
      while (i < len && source[i] !== "\n") i++
      continue
    }
    if (ch === "/" && source[i + 1] === "*") {
      i += 2
      while (i < len && !(source[i] === "*" && source[i + 1] === "/")) i++
      i += 2
      continue
    }
    if (ch === '"') {
      i++
      let value = ""
      while (i < len && source[i] !== '"') {
        if (source[i] === "\\" && i + 1 < len) {
          const next = source[i + 1]
          if (next === "n") value += "\n"
          else if (next === "r") value += "\r"
          else if (next === "t") value += "\t"
          else if (next !== undefined) value += next
          i += 2
        } else {
          value += source[i] ?? ""
          i++
        }
      }
      if (i >= len) failValidation("unterminated Rust string literal")
      i++
      tokens.push({ kind: "string", value })
      continue
    }
    if (isRustIdentStart(ch)) {
      let end = i + 1
      while (end < len) {
        const next = source[end]
        if (next === undefined || !isRustIdentPart(next)) break
        end++
      }
      tokens.push({ kind: "ident", value: source.slice(i, end) })
      i = end
      continue
    }
    tokens.push({ kind: "punct", value: ch })
    i++
  }
  return tokens
}

function expectToken(tokens: readonly Token[], index: number, kind: Token["kind"], value?: string): Token {
  const token = tokens[index]
  if (!token || token.kind !== kind || (value !== undefined && token.value !== value)) {
    failValidation(`unexpected Rust token at ${index}: expected ${kind}${value ? `(${value})` : ""}`)
  }
  return token
}

function parseRustModIndex(source: string): { readonly mods: ReadonlySet<string>; readonly groups: readonly string[] } {
  const tokens = scanRustTokens(source)
  const mods = new Set<string>()
  const groups: string[] = []
  const seenGroups = new Set<string>()
  for (let i = 0; i < tokens.length; i++) {
    const cur = tokens[i]
    const next = tokens[i + 1]
    const after = tokens[i + 2]
    if (cur?.kind === "ident" && cur.value === "mod" && next?.kind === "ident" && after?.kind === "punct" && after.value === ";") {
      mods.add(next.value)
    }
    if (cur?.kind === "ident" && cur.value === "const" && next?.kind === "ident" && next.value === "GROUPS") {
      let cursor = i + 2
      while (cursor < tokens.length && !(tokens[cursor]?.kind === "punct" && tokens[cursor]?.value === "=")) cursor++
      expectToken(tokens, cursor, "punct", "=")
      cursor++
      if (tokens[cursor]?.kind === "punct" && tokens[cursor]?.value === "&") cursor++
      expectToken(tokens, cursor, "punct", "[")
      cursor++
      while (cursor < tokens.length) {
        const item = tokens[cursor]
        if (item?.kind === "punct" && item.value === "]") break
        const modTok = expectToken(tokens, cursor, "ident")
        expectToken(tokens, cursor + 1, "punct", ":")
        expectToken(tokens, cursor + 2, "punct", ":")
        expectToken(tokens, cursor + 3, "ident", "CODES")
        cursor += 4
        if (tokens[cursor]?.kind === "punct" && tokens[cursor]?.value === ",") cursor++
        if (seenGroups.has(modTok.value)) failValidation(`duplicate GROUPS entry ${modTok.value}::CODES`)
        seenGroups.add(modTok.value)
        groups.push(modTok.value)
      }
    }
  }
  return { mods, groups }
}

function parseRustCodeModule(source: string, filename: string): DeclaredDiagnosticCode[] {
  const tokens = scanRustTokens(source)
  let cursor = -1
  for (let i = 0; i + 1 < tokens.length; i++) {
    if (tokens[i]?.kind === "ident" && tokens[i]?.value === "const" && tokens[i + 1]?.kind === "ident" && tokens[i + 1]?.value === "CODES") {
      cursor = i + 2
      break
    }
  }
  if (cursor < 0) failValidation(`${filename}: missing CODES constant`)
  while (cursor < tokens.length && !(tokens[cursor]?.kind === "punct" && tokens[cursor]?.value === "=")) cursor++
  expectToken(tokens, cursor, "punct", "=")
  cursor++
  if (tokens[cursor]?.kind === "punct" && tokens[cursor]?.value === "&") cursor++
  expectToken(tokens, cursor, "punct", "[")
  cursor++
  const entries: DeclaredDiagnosticCode[] = []
  while (cursor < tokens.length) {
    if (tokens[cursor]?.kind === "punct" && tokens[cursor]?.value === "]") break
    expectToken(tokens, cursor, "ident", "CodeDecl")
    expectToken(tokens, cursor + 1, "punct", "{")
    cursor += 2
    let code: string | undefined
    let tier: string | undefined
    let severity: string | undefined
    let message: string | undefined
    let since: string | undefined
    while (cursor < tokens.length) {
      if (tokens[cursor]?.kind === "punct" && tokens[cursor]?.value === "}") {
        cursor++
        break
      }
      const field = expectToken(tokens, cursor, "ident").value
      expectToken(tokens, cursor + 1, "punct", ":")
      cursor += 2
      if (field === "code" && code === undefined) {
        code = expectToken(tokens, cursor, "string").value
        cursor++
      } else if (field === "message" && message === undefined) {
        message = expectToken(tokens, cursor, "string").value
        cursor++
      } else if (field === "since" && since === undefined) {
        since = expectToken(tokens, cursor, "string").value
        cursor++
      } else if (field === "tier" && tier === undefined) {
        expectToken(tokens, cursor, "ident", "Tier")
        expectToken(tokens, cursor + 1, "punct", ":")
        expectToken(tokens, cursor + 2, "punct", ":")
        tier = expectToken(tokens, cursor + 3, "ident").value
        cursor += 4
      } else if (field === "severity" && severity === undefined) {
        expectToken(tokens, cursor, "ident", "Severity")
        expectToken(tokens, cursor + 1, "punct", ":")
        expectToken(tokens, cursor + 2, "punct", ":")
        const variant = expectToken(tokens, cursor + 3, "ident").value
        if (variant === "Error") severity = "error"
        else if (variant === "Warning") severity = "warning"
        else if (variant === "Info") severity = "info"
        else failValidation(`${filename}: invalid Severity variant ${variant}`)
        cursor += 4
      } else {
        failValidation(`${filename}: unexpected or duplicate CodeDecl field ${field}`)
      }
      if (tokens[cursor]?.kind === "punct" && tokens[cursor]?.value === ",") cursor++
    }
    if (code === undefined || tier === undefined || severity === undefined || message === undefined || since === undefined) {
      failValidation(`${filename}: incomplete CodeDecl entry`)
    }
    entries.push({ code, tier, severity, message, since })
    if (tokens[cursor]?.kind === "punct" && tokens[cursor]?.value === ",") cursor++
  }
  return entries
}

/** Read and validate all typed Rust diagnostic code declarations from `src/codes/declarations`. */
export function readRustDiagnosticDeclarations(directory: string): DeclaredDiagnosticCode[] {
  const { mods, groups } = parseRustModIndex(readFileSync(join(directory, "mod.rs"), "utf8"))
  const disk = readdirSync(directory)
    .filter(name => name.endsWith(".rs") && name !== "mod.rs")
    .map(name => name.slice(0, -3))
    .sort()
  if (groups.length === 0 || mods.size !== groups.length || disk.length !== groups.length) {
    failValidation("diagnostic declaration modules in mod.rs, GROUPS, and disk must match")
  }
  for (const name of disk) {
    if (!mods.has(name) || !groups.includes(name)) {
      failValidation(`diagnostic declaration module ${name}.rs is missing from mod.rs or GROUPS`)
    }
  }
  const records = groups.flatMap(name => parseRustCodeModule(readFileSync(join(directory, `${name}.rs`), "utf8"), `${name}.rs`))
  records.sort((left, right) => Buffer.compare(Buffer.from(left.code), Buffer.from(right.code)))
  return records
}

if (import.meta.main) currentProcess().stdout.write(JSON.stringify([...toolEmissions()].sort()))
