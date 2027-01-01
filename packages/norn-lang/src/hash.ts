import { createHash } from "node:crypto"

export const SEMANTIC_HASH_PROFILE = {
  id: "norn-lang-semantic-v1",
  advisoryOnly: true,
  distinctFromNorn1ReceiptHash: true,
  keySortOrder: "utf16-code-unit",
  unicodeNormalization: "none",
  stripsProvenanceSourcePath: true,
} as const

export type JsonValue =
  | null
  | boolean
  | number
  | string
  | readonly JsonValue[]
  | { readonly [key: string]: JsonValue }

type LosslessJson =
  | { readonly kind: "null" }
  | { readonly kind: "bool"; readonly value: boolean }
  | { readonly kind: "number"; readonly raw: string }
  | { readonly kind: "string"; readonly value: string }
  | { readonly kind: "array"; readonly items: readonly LosslessJson[] }
  | { readonly kind: "object"; readonly entries: readonly (readonly [string, LosslessJson])[] }

const MAX_JSON_DEPTH = 256
const MAX_EXPONENT_DIGITS = 1000

function normalizeJsonNumberLexeme(raw: string): string {
  const m = /^(-)?(\d+)(?:\.(\d+))?(?:[eE]([+-]?\d+))?$/.exec(raw)
  if (m === null) {
    throw new Error(`invalid JSON number lexeme: '${raw}'`)
  }
  const neg = m[1] === "-"
  const intPart = m[2]!
  const fracPart = m[3] ?? ""
  const expRaw = m[4]
  if (expRaw !== undefined) {
    const expDigits = expRaw.startsWith("+") || expRaw.startsWith("-") ? expRaw.slice(1) : expRaw
    if (expDigits.length > MAX_EXPONENT_DIGITS) {
      throw new Error(`JSON number exponent exceeds ${MAX_EXPONENT_DIGITS} digits`)
    }
  }
  const expPart = expRaw !== undefined ? BigInt(expRaw) : 0n

  let digits = `${intPart}${fracPart}`
  let exp = expPart - BigInt(fracPart.length)

  let lead = 0
  while (lead < digits.length && digits[lead] === "0") lead += 1
  digits = digits.slice(lead)
  if (digits.length === 0) {
    return "0"
  }

  let trail = digits.length
  while (trail > 0 && digits[trail - 1] === "0") {
    trail -= 1
    exp += 1n
  }
  digits = digits.slice(0, trail)

  const sign = neg ? "-" : ""
  const lenBig = BigInt(digits.length)
  if (exp >= 0n && lenBig + exp <= 1000n) {
    return `${sign}${digits}${"0".repeat(Number(exp))}`
  }
  if (exp < 0n && -exp < lenBig) {
    const split = Number(lenBig + exp)
    return `${sign}${digits.slice(0, split)}.${digits.slice(split)}`
  }
  if (exp < 0n && -exp >= lenBig && -exp <= 1000n) {
    const zeros = Number(-exp - lenBig)
    return `${sign}0.${"0".repeat(zeros)}${digits}`
  }
  const sciExp = exp + lenBig - 1n
  const absSciExp = sciExp < 0n ? -sciExp : sciExp
  if (absSciExp.toString(10).length > MAX_EXPONENT_DIGITS) {
    throw new Error(`normalized JSON number exponent exceeds ${MAX_EXPONENT_DIGITS} digits`)
  }
  const mantissa = digits.length > 1 ? `${digits[0]!}.${digits.slice(1)}` : digits
  return `${sign}${mantissa}e${sciExp.toString(10)}`
}

function parseLosslessJson(text: string): LosslessJson {
  let i = 0
  const len = text.length

  const skipWs = (): void => {
    while (i < len) {
      const c = text.charCodeAt(i)
      if (c === 32 || c === 9 || c === 10 || c === 13) {
        i += 1
      } else {
        break
      }
    }
  }

  const parseString = (): string => {
    const start = i
    if (text[i] !== '"') {
      throw new Error(`invalid JSON string at offset ${i}`)
    }
    i += 1
    while (i < len) {
      const c = text[i]!
      if (c === '"') {
        i += 1
        return JSON.parse(text.slice(start, i)) as string
      }
      if (c === "\\") {
        i += 2
        continue
      }
      if (text.charCodeAt(i) < 0x20) {
        throw new Error(`unescaped control character in JSON string at offset ${i}`)
      }
      i += 1
    }
    throw new Error("unterminated JSON string")
  }

  const parseNumber = (): string => {
    const start = i
    if (text[i] === "-") i += 1
    if (i >= len) throw new Error(`invalid JSON number at offset ${start}`)
    if (text[i] === "0") {
      i += 1
    } else if (text[i]! >= "1" && text[i]! <= "9") {
      while (i < len && text[i]! >= "0" && text[i]! <= "9") i += 1
    } else {
      throw new Error(`invalid JSON number at offset ${start}`)
    }
    if (i < len && text[i] === ".") {
      i += 1
      const fracStart = i
      while (i < len && text[i]! >= "0" && text[i]! <= "9") i += 1
      if (i === fracStart) throw new Error(`invalid JSON fraction at offset ${start}`)
    }
    if (i < len && (text[i] === "e" || text[i] === "E")) {
      i += 1
      if (i < len && (text[i] === "+" || text[i] === "-")) i += 1
      const expStart = i
      while (i < len && text[i]! >= "0" && text[i]! <= "9") i += 1
      if (i === expStart) throw new Error(`invalid JSON exponent at offset ${start}`)
    }
    return normalizeJsonNumberLexeme(text.slice(start, i))
  }

  const parseValue = (depth: number): LosslessJson => {
    if (depth > MAX_JSON_DEPTH) {
      throw new Error(`JSON nesting depth exceeds ${MAX_JSON_DEPTH}`)
    }
    skipWs()
    if (i >= len) throw new Error("unexpected end of JSON input")
    const ch = text[i]!
    if (ch === '"') return { kind: "string", value: parseString() }
    if (ch === "{") {
      i += 1
      skipWs()
      const map = new Map<string, LosslessJson>()
      if (text[i] === "}") {
        i += 1
        return { kind: "object", entries: [] }
      }
      while (true) {
        skipWs()
        const key = parseString()
        skipWs()
        if (text[i] !== ":") throw new Error(`expected ':' after JSON key at offset ${i}`)
        i += 1
        const val = parseValue(depth + 1)
        if (map.has(key)) {
          throw new Error(`duplicate JSON object key '${key}'`)
        }
        map.set(key, val)
        skipWs()
        if (text[i] === ",") {
          i += 1
          continue
        }
        if (text[i] === "}") {
          i += 1
          break
        }
        throw new Error(`expected ',' or '}' in JSON object at offset ${i}`)
      }
      return { kind: "object", entries: [...map.entries()] }
    }
    if (ch === "[") {
      i += 1
      skipWs()
      const items: LosslessJson[] = []
      if (text[i] === "]") {
        i += 1
        return { kind: "array", items }
      }
      while (true) {
        items.push(parseValue(depth + 1))
        skipWs()
        if (text[i] === ",") {
          i += 1
          continue
        }
        if (text[i] === "]") {
          i += 1
          break
        }
        throw new Error(`expected ',' or ']' in JSON array at offset ${i}`)
      }
      return { kind: "array", items }
    }
    if (text.startsWith("true", i)) {
      i += 4
      return { kind: "bool", value: true }
    }
    if (text.startsWith("false", i)) {
      i += 5
      return { kind: "bool", value: false }
    }
    if (text.startsWith("null", i)) {
      i += 4
      return { kind: "null" }
    }
    if (ch === "-" || (ch >= "0" && ch <= "9")) {
      return { kind: "number", raw: parseNumber() }
    }
    throw new Error(`unexpected JSON token '${ch}' at offset ${i}`)
  }

  const value = parseValue(0)
  skipWs()
  if (i !== len) {
    throw new Error(`trailing JSON content at offset ${i}`)
  }
  return value
}

function canonicalizeLossless(node: LosslessJson): string {
  switch (node.kind) {
    case "null":
      return "null"
    case "bool":
      return node.value ? "true" : "false"
    case "number":
      return node.raw
    case "string":
      return JSON.stringify(node.value)
    case "array":
      return `[${node.items.map(canonicalizeLossless).join(",")}]`
    case "object": {
      const sorted = [...node.entries].sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0))
      return `{${sorted.map(([k, v]) => `${JSON.stringify(k)}:${canonicalizeLossless(v)}`).join(",")}}`
    }
  }
}

function stripLosslessSourcePath(node: LosslessJson): LosslessJson {
  if (node.kind !== "object") {
    throw new Error("artifact envelope must be a JSON object")
  }
  const entries = node.entries.map(([k, v]): readonly [string, LosslessJson] => {
    if (k === "provenance" && v.kind === "object") {
      return [k, { kind: "object", entries: v.entries.filter(([pk]) => pk !== "sourcePath") }]
    }
    return [k, v]
  })
  return { kind: "object", entries }
}

function validateAndSortLosslessEnvelopes(root: LosslessJson): readonly (readonly [string, LosslessJson])[] {
  if (root.kind !== "array") {
    throw new Error("artifact set JSON must be an array")
  }
  const seen = new Set<string>()
  const pairs: (readonly [string, LosslessJson])[] = []
  for (const item of root.items) {
    if (item.kind !== "object") {
      throw new Error("artifact envelope must be a JSON object")
    }
    const idEntry = item.entries.find(([k]) => k === "artifactId")
    const id = idEntry !== undefined && idEntry[1].kind === "string" ? idEntry[1].value : ""
    if (id.length === 0) {
      throw new Error("artifact envelope missing string artifactId")
    }
    if (seen.has(id)) {
      throw new Error(`duplicate artifactId in artifact set: '${id}'`)
    }
    seen.add(id)
    pairs.push([id, item])
  }
  return pairs.sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0))
}

export function canonicalJson(value: unknown): string {
  if (value === null || typeof value === "boolean" || typeof value === "string") {
    return JSON.stringify(value)
  }
  if (typeof value === "number") {
    if (!Number.isFinite(value)) {
      throw new Error(`non-finite number in canonical JSON: ${String(value)}`)
    }
    return normalizeJsonNumberLexeme(Object.is(value, -0) ? "0" : JSON.stringify(value))
  }
  if (typeof value === "bigint") {
    return normalizeJsonNumberLexeme(value.toString(10))
  }
  if (Array.isArray(value)) {
    return `[${value.map((item) => canonicalJson(item)).join(",")}]`
  }
  if (typeof value === "object") {
    const record = value as Record<string, unknown>
    const keys = Object.keys(record).filter((k) => record[k] !== undefined).sort()
    return `{${keys.map((k) => `${JSON.stringify(k)}:${canonicalJson(record[k])}`).join(",")}}`
  }
  throw new Error(`unsupported canonical JSON value type: ${typeof value}`)
}

function losslessContainsLossyNumber(node: LosslessJson): boolean {
  if (node.kind === "number") {
    const num = Number(node.raw)
    if (!Number.isFinite(num)) return true
    const jsLexeme = Object.is(num, -0) ? "0" : JSON.stringify(num)
    return normalizeJsonNumberLexeme(jsLexeme) !== normalizeJsonNumberLexeme(node.raw)
  }
  if (node.kind === "array") {
    return node.items.some((item) => losslessContainsLossyNumber(item))
  }
  if (node.kind === "object") {
    return node.entries.some(([, val]) => losslessContainsLossyNumber(val))
  }
  return false
}

export function hasLossyJsonNumber(rawJson: string): boolean {
  return losslessContainsLossyNumber(parseLosslessJson(rawJson))
}

export function canonicalJsonText(rawJson: string): string {
  return canonicalizeLossless(parseLosslessJson(rawJson))
}

export function sha256Hex(text: string): string {
  return `sha256:${createHash("sha256").update(text, "utf8").digest("hex")}`
}

function setOwnProperty(target: Record<string, unknown>, key: string, value: unknown): void {
  Object.defineProperty(target, key, {
    value,
    enumerable: true,
    configurable: true,
    writable: true,
  })
}

export function stripSourcePath(envelope: Record<string, unknown>): Record<string, unknown> {
  const out = Object.create(null) as Record<string, unknown>
  for (const key of Object.keys(envelope)) {
    const val = envelope[key]
    if (key === "provenance" && val !== null && typeof val === "object" && !Array.isArray(val)) {
      const prov = val as Record<string, unknown>
      const cleaned = Object.create(null) as Record<string, unknown>
      for (const pk of Object.keys(prov)) {
        if (pk !== "sourcePath") {
          setOwnProperty(cleaned, pk, prov[pk])
        }
      }
      setOwnProperty(out, key, cleaned)
    } else {
      setOwnProperty(out, key, val)
    }
  }
  return out
}

export function semanticArtifactHash(envelope: Record<string, unknown>): string {
  return sha256Hex(canonicalJson(stripSourcePath(envelope)))
}

function validateAndSortEnvelopes(
  envelopes: readonly Record<string, unknown>[],
): readonly (readonly [string, Record<string, unknown>])[] {
  const seen = new Set<string>()
  return envelopes
    .map((env) => {
      const id = typeof env["artifactId"] === "string" ? env["artifactId"] : ""
      if (id.length === 0) {
        throw new Error("artifact envelope missing string artifactId")
      }
      if (seen.has(id)) {
        throw new Error(`duplicate artifactId in artifact set: '${id}'`)
      }
      seen.add(id)
      return [id, env] as const
    })
    .sort((a, b) => (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0))
}

export function definitionHashes(envelopes: readonly Record<string, unknown>[]): ReadonlyMap<string, string> {
  const entries = validateAndSortEnvelopes(envelopes).map(([id, env]) => [id, semanticArtifactHash(env)] as const)
  return new Map(entries)
}

export function semanticSetHash(envelopes: readonly Record<string, unknown>[]): string {
  const stripped = validateAndSortEnvelopes(envelopes).map(([, env]) => stripSourcePath(env))
  return sha256Hex(canonicalJson(stripped))
}

export function definitionHashesFromJson(rawJson: string): ReadonlyMap<string, string> {
  const pairs = validateAndSortLosslessEnvelopes(parseLosslessJson(rawJson))
  return new Map(pairs.map(([id, env]) => [id, sha256Hex(canonicalizeLossless(stripLosslessSourcePath(env)))]))
}

export function semanticSetHashFromJson(rawJson: string): string {
  const pairs = validateAndSortLosslessEnvelopes(parseLosslessJson(rawJson))
  const stripped: LosslessJson = {
    kind: "array",
    items: pairs.map(([, env]) => stripLosslessSourcePath(env)),
  }
  return sha256Hex(canonicalizeLossless(stripped))
}

export function extractEnvelopeScope(
  envelopes: readonly Record<string, unknown>[],
): { readonly org?: string; readonly env?: string } {
  let seenAny = false
  let org: string | undefined
  let env: string | undefined
  for (const item of envelopes) {
    const scope = item["scope"]
    const rec = scope !== null && typeof scope === "object" && !Array.isArray(scope)
      ? (scope as Record<string, unknown>)
      : undefined
    const orgId = rec !== undefined && typeof rec["orgId"] === "string" ? rec["orgId"] : undefined
    const envId = rec !== undefined && typeof rec["environmentId"] === "string" ? rec["environmentId"] : undefined
    if (!seenAny) {
      seenAny = true
      org = orgId
      env = envId
      continue
    }
    if (org !== orgId) {
      throw new Error(`mixed scope.orgId values in artifact set: '${org ?? "<none>"}' vs '${orgId ?? "<none>"}'`)
    }
    if (env !== envId) {
      throw new Error(`mixed scope.environmentId values in artifact set: '${env ?? "<none>"}' vs '${envId ?? "<none>"}'`)
    }
  }
  return { ...(org !== undefined ? { org } : {}), ...(env !== undefined ? { env } : {}) }
}
