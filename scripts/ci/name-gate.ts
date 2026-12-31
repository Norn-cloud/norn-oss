import { join, resolve } from "node:path"
import {
  type AppError,
  Data,
  Effect,
  currentProcess,
  getEnv,
  readFileText,
  readStdinText,
  runCaptureBytes,
  runMain,
  writeErrLine,
  writeLine,
} from "./lib/runtime.ts"

export const TERMS_REL = ".github/name-gate.json"
const TOKEN_RE = /[a-z0-9]+/gi
const CACHE_LIMIT = 131_072

const SECRETS: readonly (readonly [string, RegExp])[] = [
  ["secret-aws-access-key", /(?<![A-Z0-9])(?:AKIA|ASIA)(?![0-9A-Z]{9}EXAMPLE)[0-9A-Z]{16}(?![A-Z0-9])/g],
  ["secret-github-token", /(?<![A-Za-z0-9])gh[pousr]_[A-Za-z0-9]{36,}/g],
  ["secret-github-pat", /github_pat_\w{40,}/g],
  ["secret-private-key", /-----BEGIN (?:[A-Z0-9]+ )*PRIVATE KEY-----/g],
  ["secret-slack-token", /xox[abprs]-[A-Za-z0-9-]{10,}/g],
  ["secret-anthropic-key", /sk-ant-[\w-]{20,}/g],
  ["secret-openai-key", /(?<![\w-])sk-(?:proj-)?[A-Za-z0-9]{32,}/g],
  ["secret-google-api-key", /AIza[\w-]{35}/g],
  ["secret-stripe-live-key", /(?:sk|rk)_live_[A-Za-z0-9]{16,}/g],
  ["secret-bearer-jwt", /eyJ[\w-]{10,}\.eyJ[\w-]{10,}\.[\w-]{32,}/g],
]

const rx = (parts: readonly string[]) => new RegExp(parts.join(""), "g")

const LEAD = String.raw`(?:<[^>\n]{0,200}>|[^\w\n<]){0,32}`
const LINE = "(?:^|<!--)"
const FOOTER = String.raw`(?:generated|created)[ \t]+(?:with|by|using)[ \t]+`
const TOOL = ["(?:cl", "aude|co", "dex|cur", "sor|cop", "ilot|ai)"].join("")
const PROSE = ["(?!cur", String.raw`sor[ \t]+(?!(?:agents?|and|cli|composer|editor|for|from|ide|in|on|using|via|with)\b)[a-z])`].join("")

const RESIDUE: readonly (readonly [string, RegExp])[] = [
  ["residue-attribution", rx([
    "(?im:", LINE, LEAD, String.raw`(?:co-auth`, String.raw`ored-by|assisted-by)[ \t]*:)`,
    "|(?m:", LINE, LEAD, "(?i:", FOOTER, ")[*_`]*", PROSE, "(?i:", TOOL, String.raw`\b))`,
    "|(?im:", LINE, LEAD, FOOTER, "[*_`]*", TOOL, String.raw`(?:[ \t]+code)?\b`, LEAD, "$)",
    String.raw`|(?i:\b`, FOOTER, String.raw`[*_]*\[[*_]*`, TOOL, String.raw`\b)`,
    String.raw`|(?i:\bnore`, String.raw`ply@(?:anth`, "ropic|op", String.raw`enai)\.com\b)`,
  ])],
  ["residue-reviewer", rx([String.raw`\b(?:S`, "ol|F", "able|A", "stra|C", "odeRabbit|C", "oderabbit|c", "oderabbit|G", String.raw`reptile)\b`])],
  ["residue-round", rx([String.raw`\b[Rr]`, String.raw`ound \d+\b|\b[rR]\d{1,2} [SB]\d+\b`])],
  ["residue-lane", rx([String.raw`\b[Ll]`, String.raw`ane[- ](?:[A-Z][A-Z0-9]*\b|[a-z]\b|[a-z]+-\d+\b)|\(agent, pr`, String.raw`oposed\)`])],
  ["residue-ruling", rx([String.raw`\b(?:[Cc]`, "oordinator|[Oo]wner|[Ll]ead) (?:r", "uling|d", "ecision|d", "ecisions|q", String.raw`uote)\b|\(c`, String.raw`oordinator\)`])],
  ["residue-decision-id", /(?<!const )(?<!Number\()\bD\d{2,3}\b/g],
  ["residue-task-id", /(?<![-\w/])T\d+-[A-Z][A-Z0-9]*(?:-\d+[a-z]?)?\b/g],
  ["residue-slice", rx([String.raw`\b(?:this|next|the next|a later) s`, String.raw`lice\b`])],
  ["residue-cloudflare-account", /[Aa][Cc][Cc][Oo][Uu][Nn][Tt][_ -]?[Ii][Dd]\W{0,8}[0-9a-f]{32}\b|accounts\/[0-9a-f]{32}\b/g],
]

const anyOf = (patterns: readonly (readonly [string, RegExp])[]) => new RegExp(patterns.map(([, re]) => `(?:${re.source})`).join("|"))
const SECRET_ANY_PATTERN = anyOf(SECRETS)
const RESIDUE_ANY_PATTERN = anyOf(RESIDUE)

export class RefusedError extends Data.TaggedError("RefusedError")<{
  readonly message: string
}> {}

interface AnchorSpec {
  readonly first: string
  readonly fold: boolean
  readonly word: boolean
  readonly kind: HashKind
  readonly lengths: readonly number[]
}

type HashKind = "cs" | "ci" | "wcs" | "wci"

function isAscii(text: string): boolean {
  for (let i = 0; i < text.length; i += 1) {
    if (text.charCodeAt(i) > 0x7f) return false
  }
  return true
}

function isAsciiAlnum(ch: string): boolean {
  const code = ch.charCodeAt(0)
  return (code >= 48 && code <= 57) || (code >= 65 && code <= 90) || (code >= 97 && code <= 122)
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value)
}

function bisectRight(arr: readonly number[], value: number): number {
  let lo = 0
  let hi = arr.length
  while (lo < hi) {
    const mid = (lo + hi) >>> 1
    if (value < arr[mid]!) hi = mid
    else lo = mid + 1
  }
  return lo
}

export class Terms {
  readonly salt: string
  readonly words: ReadonlyMap<string, string>
  readonly lengths: readonly number[]
  readonly raw: ReadonlyMap<string, string>
  readonly anchors: readonly AnchorSpec[]
  private readonly prefixes: Readonly<Record<HashKind, Uint8Array>>
  private readonly wordCache: Readonly<Record<"cs" | "ci", Map<string, string | null>>>
  private readonly rawCache: Readonly<Record<HashKind, Map<string, string | null>>>

  private constructor(
    salt: string,
    words: ReadonlyMap<string, string>,
    lengths: readonly number[],
    raw: ReadonlyMap<string, string>,
    anchors: readonly AnchorSpec[],
  ) {
    this.salt = salt
    this.words = words
    this.lengths = lengths
    this.raw = raw
    this.anchors = anchors
    const enc = new TextEncoder()
    this.prefixes = {
      cs: enc.encode(`${salt}\0cs\0`),
      ci: enc.encode(`${salt}\0ci\0`),
      wcs: enc.encode(`${salt}\0wcs\0`),
      wci: enc.encode(`${salt}\0wci\0`),
    }
    this.wordCache = { cs: new Map(), ci: new Map() }
    this.rawCache = { cs: new Map(), ci: new Map(), wcs: new Map(), wci: new Map() }
  }

  static parse(document: unknown): Effect.Effect<Terms, RefusedError> {
    if (!isRecord(document) || document.format !== "norn-name-gate/1" || typeof document.salt !== "string" || !document.salt) {
      return Effect.fail(new RefusedError({ message: `${TERMS_REL}: not a norn-name-gate/1 document with a salt` }))
    }
    const words = new Map<string, string>()
    const rawWords = Array.isArray(document.words) ? document.words : []
    for (const entry of rawWords) {
      if (!isRecord(entry) || typeof entry.hash !== "string" || typeof entry.id !== "string") {
        return Effect.fail(new RefusedError({ message: `${TERMS_REL}: malformed word entry` }))
      }
      words.set(entry.hash, entry.id)
    }
    const lengthSet = new Set<number>()
    const rawLengths = Array.isArray(document.word_lengths) ? document.word_lengths : []
    for (const n of rawLengths) {
      const num = Number(n)
      if (!Number.isInteger(num) || num <= 0) {
        return Effect.fail(new RefusedError({ message: `${TERMS_REL}: malformed word_lengths` }))
      }
      lengthSet.add(num)
    }
    const lengths = [...lengthSet].sort((a, b) => a - b)

    const raw = new Map<string, string>()
    const rawEntries = Array.isArray(document.raw) ? document.raw : []
    for (const entry of rawEntries) {
      if (!isRecord(entry) || typeof entry.hash !== "string" || typeof entry.id !== "string") {
        return Effect.fail(new RefusedError({ message: `${TERMS_REL}: malformed raw entry` }))
      }
      raw.set(entry.hash, entry.id)
    }

    const anchorGroups = new Map<string, { first: string; fold: boolean; word: boolean; lengths: Set<number> }>()
    const rawAnchors = Array.isArray(document.raw_anchors) ? document.raw_anchors : []
    for (const anchor of rawAnchors) {
      if (!isRecord(anchor) || typeof anchor.first !== "string") {
        return Effect.fail(new RefusedError({ message: `${TERMS_REL}: malformed raw_anchor` }))
      }
      const first = anchor.first
      const fold = Boolean(anchor.fold)
      const word = Boolean(anchor.word)
      const length = Number(anchor.length)
      if (!Number.isInteger(length) || length <= 0) {
        return Effect.fail(new RefusedError({ message: `${TERMS_REL}: malformed raw_anchor length` }))
      }
      const key = `${first}\0${fold ? 1 : 0}\0${word ? 1 : 0}`
      const existing = anchorGroups.get(key)
      if (existing) {
        existing.lengths.add(length)
      } else {
        anchorGroups.set(key, { first, fold, word, lengths: new Set([length]) })
      }
    }

    const anchors: AnchorSpec[] = []
    for (const group of anchorGroups.values()) {
      const kind: HashKind = `${group.word ? "w" : ""}${group.fold ? "ci" : "cs"}` as HashKind
      anchors.push({
        first: group.first,
        fold: group.fold,
        word: group.word,
        kind,
        lengths: [...group.lengths].sort((a, b) => a - b),
      })
    }

    return Effect.succeed(new Terms(document.salt, words, lengths, raw, anchors))
  }

  private hash16(kind: HashKind, text: string): string {
    const hasher = new Bun.CryptoHasher("sha256")
    hasher.update(this.prefixes[kind])
    hasher.update(text)
    return hasher.digest("hex").slice(0, 16)
  }

  private lookupWord(kind: "cs" | "ci", phrase: string): string | null {
    const cache = this.wordCache[kind]
    const cached = cache.get(phrase)
    if (cached !== undefined) return cached
    const hit = this.words.get(this.hash16(kind, phrase)) ?? null
    if (cache.size < CACHE_LIMIT) cache.set(phrase, hit)
    return hit
  }

  private lookupRaw(kind: HashKind, candidate: string): string | null {
    const cache = this.rawCache[kind]
    const cached = cache.get(candidate)
    if (cached !== undefined) return cached
    const hit = this.raw.get(this.hash16(kind, candidate)) ?? null
    if (cache.size < CACHE_LIMIT) cache.set(candidate, hit)
    return hit
  }

  scan(input: string): readonly (readonly [number, string])[] {
    const text = isAscii(input) ? input : input.normalize("NFKC")
    const rawHits: (readonly [number, string])[] = []

    if (this.lengths.length > 0 && this.words.size > 0) {
      const tokens: (readonly [number, string])[] = []
      TOKEN_RE.lastIndex = 0
      for (let m = TOKEN_RE.exec(text); m !== null; m = TOKEN_RE.exec(text)) {
        tokens.push([m.index, m[0]])
      }
      const total = tokens.length
      if (total > 0) {
        const tokCs = tokens.map(([, t]) => t)
        const tokCi = tokCs.map(t => t.toLowerCase())
        for (const n of this.lengths) {
          if (n === 1) {
            for (let idx = 0; idx < total; idx += 1) {
              const offset = tokens[idx]![0]
              const hitCs = this.lookupWord("cs", tokCs[idx]!)
              if (hitCs !== null) rawHits.push([offset, hitCs])
              const hitCi = this.lookupWord("ci", tokCi[idx]!)
              if (hitCi !== null) rawHits.push([offset, hitCi])
            }
          } else if (n === 2 && total >= 2) {
            for (let idx = 0; idx < total - 1; idx += 1) {
              const offset = tokens[idx]![0]
              const hitCs = this.lookupWord("cs", `${tokCs[idx]!} ${tokCs[idx + 1]!}`)
              if (hitCs !== null) rawHits.push([offset, hitCs])
              const hitCi = this.lookupWord("ci", `${tokCi[idx]!} ${tokCi[idx + 1]!}`)
              if (hitCi !== null) rawHits.push([offset, hitCi])
            }
          } else if (n <= total) {
            for (let idx = 0; idx <= total - n; idx += 1) {
              const offset = tokens[idx]![0]
              const hitCs = this.lookupWord("cs", tokCs.slice(idx, idx + n).join(" "))
              if (hitCs !== null) rawHits.push([offset, hitCs])
              const hitCi = this.lookupWord("ci", tokCi.slice(idx, idx + n).join(" "))
              if (hitCi !== null) rawHits.push([offset, hitCi])
            }
          }
        }
      }
    }

    if (this.anchors.length > 0 && this.raw.size > 0) {
      const folded = text.toLowerCase()
      for (const anchor of this.anchors) {
        const source = anchor.fold ? folded : text
        const srcLen = source.length
        let pos = source.indexOf(anchor.first)
        while (pos !== -1) {
          if (!(anchor.word && pos > 0 && isAsciiAlnum(source[pos - 1]!))) {
            for (const length of anchor.lengths) {
              const end = pos + length
              if (end > srcLen) continue
              if (anchor.word && end < srcLen && isAsciiAlnum(source[end]!)) continue
              const hit = this.lookupRaw(anchor.kind, source.slice(pos, end))
              if (hit !== null) rawHits.push([pos, hit])
            }
          }
          pos = source.indexOf(anchor.first, pos + 1)
        }
      }
    }

    for (const [any, patterns] of [[SECRET_ANY_PATTERN, SECRETS], [RESIDUE_ANY_PATTERN, RESIDUE]] as const) {
      if (!any.test(text)) continue
      for (const [name, re] of patterns) {
        re.lastIndex = 0
        for (let m = re.exec(text); m !== null; m = re.exec(text)) {
          rawHits.push([m.index, name])
        }
      }
    }

    if (rawHits.length === 0) return []
    const starts: number[] = [0]
    let nl = text.indexOf("\n")
    while (nl !== -1) {
      starts.push(nl + 1)
      nl = text.indexOf("\n", nl + 1)
    }
    const dedup = new Map<string, readonly [number, string]>()
    for (const [offset, term] of rawHits) {
      const line = bisectRight(starts, offset)
      dedup.set(`${line}\0${term}`, [line, term])
    }
    return [...dedup.values()].sort((a, b) => (a[0] !== b[0] ? a[0] - b[0] : a[1] < b[1] ? -1 : a[1] > b[1] ? 1 : 0))
  }
}

function startsWithBytes(body: Uint8Array, prefix: readonly number[]): boolean {
  if (body.length < prefix.length) return false
  for (let i = 0; i < prefix.length; i += 1) {
    if (body[i] !== prefix[i]) return false
  }
  return true
}

function decodeUtf32(bytes: Uint8Array, littleEndian: boolean): string | null {
  if (bytes.length % 4 !== 0) return null
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  const chars: string[] = []
  for (let i = 0; i < bytes.length; i += 4) {
    const cp = view.getUint32(i, littleEndian)
    if (cp > 0x10ffff || (cp >= 0xd800 && cp <= 0xdfff)) return null
    chars.push(String.fromCodePoint(cp))
  }
  return chars.join("")
}

function tryDecodeText(bytes: Uint8Array, encoding: "utf-8" | "utf-16le" | "utf-16be"): string | null {
  const res = Effect.runSync(
    Effect.result(
      Effect.try({
        try: () => new TextDecoder(encoding, { fatal: true }).decode(bytes),
        catch: () => "decode-error",
      }),
    ),
  )
  return res._tag === "Success" ? res.success : null
}

function extractBinaryRuns(body: Uint8Array): string {
  const runs: string[] = []
  let i = 0
  while (i < body.length) {
    const start = i
    while (i < body.length && ((body[i]! >= 0x20 && body[i]! <= 0x7e) || body[i] === 0x09)) {
      i += 1
    }
    if (i - start >= 2) {
      runs.push(Buffer.from(body.subarray(start, i)).toString("latin1"))
    }
    i += 1
  }
  i = 0
  while (i + 1 < body.length) {
    if (body[i]! >= 0x20 && body[i]! <= 0x7e && body[i + 1] === 0) {
      let end = i + 2
      while (end + 1 < body.length && body[end]! >= 0x20 && body[end]! <= 0x7e && body[end + 1] === 0) {
        end += 2
      }
      if (end - i >= 4) {
        let str = ""
        for (let p = i; p < end; p += 2) str += String.fromCharCode(body[p]!)
        runs.push(str)
      }
      i = end
    } else {
      i += 1
    }
  }
  i = 0
  while (i + 1 < body.length) {
    if (body[i] === 0 && body[i + 1]! >= 0x20 && body[i + 1]! <= 0x7e) {
      let end = i + 2
      while (end + 1 < body.length && body[end] === 0 && body[end + 1]! >= 0x20 && body[end + 1]! <= 0x7e) {
        end += 2
      }
      if (end - i >= 4) {
        let str = ""
        for (let p = i; p < end; p += 2) str += String.fromCharCode(body[p + 1]!)
        runs.push(str)
      }
      i = end
    } else {
      i += 1
    }
  }
  return runs.join("\n")
}

export function decodeBlob(body: Uint8Array): string {
  if (startsWithBytes(body, [0xff, 0xfe, 0x00, 0x00])) {
    const decoded = decodeUtf32(body.subarray(4), true)
    if (decoded !== null) return decoded
  } else if (startsWithBytes(body, [0x00, 0x00, 0xfe, 0xff])) {
    const decoded = decodeUtf32(body.subarray(4), false)
    if (decoded !== null) return decoded
  } else if (startsWithBytes(body, [0xef, 0xbb, 0xbf])) {
    const decoded = tryDecodeText(body.subarray(3), "utf-8")
    if (decoded !== null) return decoded
  } else if (startsWithBytes(body, [0xff, 0xfe])) {
    const decoded = tryDecodeText(body.subarray(2), "utf-16le")
    if (decoded !== null) return decoded
  } else if (startsWithBytes(body, [0xfe, 0xff])) {
    const decoded = tryDecodeText(body.subarray(2), "utf-16be")
    if (decoded !== null) return decoded
  }
  if (!body.includes(0)) {
    const decoded = tryDecodeText(body, "utf-8")
    if (decoded !== null) return decoded
  }
  return extractBinaryRuns(body)
}

function gitBytes(
  root: string,
  args: readonly string[],
  stdin?: Uint8Array,
): Effect.Effect<Uint8Array, RefusedError> {
  return Effect.flatMap(
    Effect.mapError(
      runCaptureBytes(["git", "-C", root, ...args], stdin !== undefined ? { stdin } : undefined),
      err => new RefusedError({ message: `git ${args[0] ?? ""}: ${err.message}` }),
    ),
    res =>
      res.exitCode === 0
        ? Effect.succeed(res.stdout)
        : Effect.fail(
            new RefusedError({
              message: `git ${args[0] ?? ""}: ${new TextDecoder().decode(res.stderr).trim()}`,
            }),
          ),
  )
}

function readBlobs(
  root: string,
  rev: string,
  paths: readonly string[],
): Effect.Effect<readonly (readonly [string, Uint8Array])[], RefusedError> {
  return Effect.gen(function* () {
    for (const p of paths) {
      if (p.includes("\n")) {
        return yield* Effect.fail(new RefusedError({ message: "a path holds a newline" }))
      }
    }
    if (paths.length === 0) return []
    const request = new TextEncoder().encode(paths.map(p => `${rev}:${p}\n`).join(""))
    const stream = yield* gitBytes(root, ["cat-file", "--batch"], request)
    const out: (readonly [string, Uint8Array])[] = []
    let offset = 0
    for (const p of paths) {
      const end = stream.indexOf(0x0a, offset)
      if (end === -1) {
        return yield* Effect.fail(new RefusedError({ message: "truncated git cat-file --batch stream" }))
      }
      const header = new TextDecoder().decode(stream.subarray(offset, end)).split(" ")
      offset = end + 1
      if (header.length === 3) {
        const size = Number.parseInt(header[2]!, 10)
        if (header[1] === "blob") {
          out.push([p, stream.subarray(offset, offset + size)])
        }
        offset += size + 1
      }
    }
    return out
  })
}

export function formatReport(label: string, hits: readonly (readonly [number, string])[]): string[] {
  return hits.map(([line, term]) => `${label}:${line}: matches private term ${term}`)
}

function scanItems(terms: Terms, items: readonly (readonly [string, Uint8Array])[]): string[] {
  const found: string[] = []
  for (const [path, body] of items) {
    const pathHits = terms.scan(path)
    if (pathHits.length > 0) {
      found.push(...formatReport(`${path} (path)`, pathHits.map(([, term]) => [0, term] as const)))
    }
    const bodyHits = terms.scan(decodeBlob(body))
    if (bodyHits.length > 0) {
      found.push(...formatReport(path, bodyHits))
    }
  }
  return found
}

interface ParsedArgs {
  readonly root: string
  readonly termsPath?: string
  readonly command: "changed" | "tree" | "text"
  readonly base?: string
  readonly rev: string
}

function parseArgs(argv: readonly string[]): Effect.Effect<ParsedArgs, RefusedError> {
  let root = currentProcess().cwd()
  let termsPath: string | undefined
  let command: "changed" | "tree" | "text" | undefined
  let base: string | undefined
  let rev = "HEAD"

  let i = 0
  while (i < argv.length) {
    const arg = argv[i]!
    if (arg === "--root") {
      const val = argv[i + 1]
      if (!val) return Effect.fail(new RefusedError({ message: "--root requires a path" }))
      root = resolve(val)
      i += 2
    } else if (arg === "--terms") {
      const val = argv[i + 1]
      if (!val) return Effect.fail(new RefusedError({ message: "--terms requires a path" }))
      termsPath = resolve(val)
      i += 2
    } else if (arg === "--base") {
      const val = argv[i + 1]
      if (!val) return Effect.fail(new RefusedError({ message: "--base requires a revision" }))
      base = val
      i += 2
    } else if (arg === "--rev") {
      const val = argv[i + 1]
      if (!val) return Effect.fail(new RefusedError({ message: "--rev requires a revision" }))
      rev = val
      i += 2
    } else if ((arg === "changed" || arg === "tree" || arg === "text") && !command) {
      command = arg
      i += 1
    } else {
      return Effect.fail(new RefusedError({ message: `unexpected argument: ${arg}` }))
    }
  }

  if (!command) {
    return Effect.fail(new RefusedError({ message: "expected command: changed, tree, or text" }))
  }
  if (command === "changed" && !base) {
    return Effect.fail(new RefusedError({ message: "changed requires --base" }))
  }
  return Effect.succeed({
    root,
    ...(termsPath !== undefined ? { termsPath } : {}),
    command,
    ...(base !== undefined ? { base } : {}),
    rev,
  })
}

export function scanPullRequest(terms: Terms, title: string, body: string) {
  const hits = terms.scan(`${title}\n${body}\n`)
  const brand = "Code" + "Rabbit"
  const service = brand.toLowerCase()
  const start = `<!-- This is an auto-generated comment: release notes by ${service}.ai -->`
  const end = `<!-- end of auto-generated comment: release notes by ${service}.ai -->`
  const lines = body.split(/\r?\n/)
  const first = lines.indexOf(start)
  const last = lines.indexOf(end)
  const nextContent = (after: number) => {
    let index = after + 1
    while (lines[index] === "") index++
    return index
  }
  const stamp = nextContent(first)
  const heading = nextContent(stamp)
  if (
    first < 0 || nextContent(heading) >= last || nextContent(last) !== lines.length ||
    first !== lines.lastIndexOf(start) || last !== lines.lastIndexOf(end) ||
    lines[stamp] !== `<!-- ${service}-ai-generated:v1 -->` ||
    lines[heading] !== `## Summary by ${brand}`
  ) return hits
  const offset = title.split("\n").length + 1
  const metadata = new Set([first, stamp, heading, last])
  return hits.filter(([line, term]) => term !== "residue-reviewer" || !metadata.has(line - offset))
}

export function runNameGate(argv: readonly string[]): Effect.Effect<number, AppError> {
  const work = Effect.gen(function* () {
    const args = yield* parseArgs(argv)
    const termsFile = args.termsPath ?? join(args.root, TERMS_REL)
    const rawText = yield* Effect.mapError(
      readFileText(termsFile),
      err => new RefusedError({ message: err.message }),
    )
    const document = yield* Effect.try({
      try: () => JSON.parse(rawText) as unknown,
      catch: cause => new RefusedError({ message: String(cause) }),
    })
    const terms = yield* Terms.parse(document)
    const problems: string[] = []
    if (args.command === "text") {
      const stdinText = yield* Effect.mapError(
        readStdinText(),
        err => new RefusedError({ message: err.message }),
      )
      const title = getEnv("TITLE")
      const body = getEnv("BODY")
      const hits = getEnv("EVENT_NAME") === "pull_request" && title !== undefined && body !== undefined &&
        stdinText === `${title}\n${body}\n` ? scanPullRequest(terms, title, body) : terms.scan(stdinText)
      problems.push(...formatReport("text", hits))
    } else {
      const listing =
        args.command === "changed"
          ? yield* gitBytes(args.root, ["diff", "--no-renames", "--diff-filter=d", "--name-only", "-z", `${args.base!}...${args.rev}`])
          : yield* gitBytes(args.root, ["ls-tree", "-r", "-z", "--name-only", "--full-tree", args.rev])
      const paths = new TextDecoder()
        .decode(listing)
        .split("\0")
        .filter(p => p.length > 0)
        .sort()
      const items = yield* readBlobs(args.root, args.rev, paths)
      problems.push(...scanItems(terms, items))
    }
    for (const problem of problems) {
      yield* writeErrLine(problem)
    }
    if (problems.length > 0) {
      yield* writeErrLine(`name gate: ${problems.length} match(es); the matched text is not printed`)
      return 1
    }
    yield* writeLine("name gate: no private terms")
    return 0
  })

  return Effect.catch(work, err =>
    Effect.as(writeErrLine(`name gate: ${err.message}`), 2),
  )
}

if (import.meta.main) {
  await Effect.runPromise(runMain(runNameGate(currentProcess().argv.slice(2))))
}
