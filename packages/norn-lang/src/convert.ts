import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { emitTs } from "./emit_ts.ts"
import { formatNorn } from "./fmt.ts"
import {
  definitionHashesFromJson,
  extractEnvelopeScope,
  hasLossyJsonNumber,
  semanticSetHashFromJson,
} from "./hash.ts"
import { parseNorn } from "./parser.ts"
import { printIrToNorn } from "./print_ir.ts"
import { compileNorn, compileTsFile, type RunOptions } from "./runner.ts"
import { NornLangError, type Span } from "./span.ts"
import { validateConfinedTsSource } from "./visual_bridge.ts"

const ZERO_SPAN: Span = { file: "<convert>", start: 0, end: 0, line: 1, col: 1, endLine: 1, endCol: 1 }
const WINDOWS_RESERVED_STEM_RE = /^(?:con|prn|aux|nul|com[0-9]|lpt[0-9])$/i
const MAX_VIRTUAL_STEM_LEN = 64

function sanitizeVirtualNornFile(raw?: string): string {
  if (raw === undefined) return "convert.norn"
  const segments = raw.split(/[\\/]+/).filter((seg) => seg.length > 0 && seg !== "." && seg !== "..")
  const base = segments.length > 0 ? segments[segments.length - 1]! : ""
  const withoutExt = base.replace(/\.norn$/i, "")
  let stem = withoutExt
    .replace(/[<>:"/\\|?*\x00-\x1f\x7f]/g, "_")
    .replace(/_+/g, "_")
    .replace(/^[._\s]+|[._\s]+$/g, "")
  if (stem.length > MAX_VIRTUAL_STEM_LEN) {
    stem = stem.slice(0, MAX_VIRTUAL_STEM_LEN).replace(/[._\s]+$/g, "")
  }
  const head = stem.split(".")[0] ?? ""
  if (stem.length === 0) {
    stem = "convert"
  } else if (WINDOWS_RESERVED_STEM_RE.test(head)) {
    stem = `norn_${stem}`
  }
  return `${stem}.norn`
}

function remapErrorFile(err: unknown, fromFile: string, toFile: string): never {
  if (err instanceof NornLangError && fromFile !== toFile) {
    throw new NornLangError(
      err.diagnostics.map((d) =>
        d.span.file === fromFile ? { ...d, span: { ...d.span, file: toFile } } : d,
      ),
    )
  }
  throw err
}

export interface ConvertOptions extends RunOptions {
  readonly confineImports?: boolean
}

export interface AdapterIrOutput {
  readonly artifacts: readonly Record<string, unknown>[]
  readonly rawJson: string
}

export interface DslAdapter {
  readonly id: string
  readonly extensions: readonly string[]
  readonly toIr: (source: string, options: ConvertOptions) => Promise<AdapterIrOutput>
  readonly fromIr: (artifacts: readonly Record<string, unknown>[], rawJson: string, options: ConvertOptions) => Promise<string>
}

export interface ConvertRequest {
  readonly from: string
  readonly to: string
  readonly source: string
  readonly options?: ConvertOptions
}

export interface ConvertResult {
  readonly from: string
  readonly to: string
  readonly output: string
  readonly semanticHash: string
  readonly definitionHashes: ReadonlyMap<string, string>
  readonly verified: true
  readonly scope: { readonly org?: string; readonly env?: string }
}

function mapsEqual(a: ReadonlyMap<string, string>, b: ReadonlyMap<string, string>): boolean {
  if (a.size !== b.size) return false
  for (const [k, v] of a) {
    if (b.get(k) !== v) return false
  }
  return true
}

function validateEnvelopeArray(rawJson: string): readonly Record<string, unknown>[] {
  let parsed: unknown
  try {
    semanticSetHashFromJson(rawJson)
    parsed = JSON.parse(rawJson) as unknown
  } catch (err) {
    throw new NornLangError([
      {
        code: "NORN-LANG-CONVERT-INVALID-IR",
        severity: "error",
        message: err instanceof Error ? err.message : String(err),
        span: ZERO_SPAN,
      },
    ])
  }
  if (!Array.isArray(parsed) || parsed.length === 0) {
    throw new NornLangError([
      {
        code: "NORN-LANG-CONVERT-INVALID-IR",
        severity: "error",
        message: "IR JSON must be a non-empty array of artifact envelopes",
        span: ZERO_SPAN,
      },
    ])
  }
  for (let i = 0; i < parsed.length; i++) {
    const item = parsed[i]
    if (item === null || typeof item !== "object" || Array.isArray(item)) {
      throw new NornLangError([
        {
          code: "NORN-LANG-CONVERT-INVALID-IR",
          severity: "error",
          message: `IR envelope[${i}] must be a JSON object`,
          span: ZERO_SPAN,
        },
      ])
    }
    const env = item as Record<string, unknown>
    if (
      typeof env["artifactId"] !== "string" ||
      env["artifactId"].trim().length === 0 ||
      typeof env["irVersion"] !== "string" ||
      env["irVersion"].trim().length === 0 ||
      typeof env["kind"] !== "string" ||
      env["kind"].trim().length === 0 ||
      typeof env["namespace"] !== "string" ||
      env["namespace"].trim().length === 0 ||
      typeof env["version"] !== "string" ||
      env["version"].trim().length === 0 ||
      env["payload"] === null ||
      typeof env["payload"] !== "object" ||
      Array.isArray(env["payload"]) ||
      env["scope"] === null ||
      typeof env["scope"] !== "object" ||
      Array.isArray(env["scope"])
    ) {
      throw new NornLangError([
        {
          code: "NORN-LANG-CONVERT-INVALID-IR",
          severity: "error",
          message: `IR envelope[${i}] is missing required envelope fields (artifactId, irVersion, kind, namespace, version, payload, scope)`,
          span: ZERO_SPAN,
        },
      ])
    }
  }
  return parsed as Record<string, unknown>[]
}

function assertLosslessForJsPrinting(rawJson: string, targetDsl: string): void {
  if (hasLossyJsonNumber(rawJson)) {
    throw new NornLangError([
      {
        code: "NORN-LANG-CONVERT-PRECISION-LOSS",
        severity: "error",
        message: `cannot convert IR to '${targetDsl}': JSON contains a numeric literal that loses precision under JavaScript Number parsing`,
        span: ZERO_SPAN,
      },
    ])
  }
}

export const nornAdapter: DslAdapter = {
  id: "norn",
  extensions: [".norn"],
  async toIr(source, options) {
    const safeFile = sanitizeVirtualNornFile(options.file)
    const displayFile =
      options.file !== undefined && options.file.trim().length > 0 ? options.file : safeFile
    try {
      const compiled = await compileNorn(source, { ...options, file: safeFile })
      return {
        artifacts: compiled.artifacts,
        rawJson: compiled.rawArtifactsJson,
      }
    } catch (err) {
      remapErrorFile(err, safeFile, displayFile)
    }
  },
  async fromIr(artifacts, rawJson, options) {
    assertLosslessForJsPrinting(rawJson, "norn")
    const file = sanitizeVirtualNornFile(options.file)
    return formatNorn(printIrToNorn(artifacts), file)
  },
}

export const tsAdapter: DslAdapter = {
  id: "ts",
  extensions: [".ts"],
  async toIr(source, options) {
    if (options.confineImports !== false) {
      const err = validateConfinedTsSource(source)
      if (err !== null) {
        throw new NornLangError([
          {
            code: "NORN-LANG-CONVERT-TS-IMPORT",
            severity: "error",
            message: err,
            span: ZERO_SPAN,
          },
        ])
      }
    }
    const dir = mkdtempSync(join(tmpdir(), "norn-convert-ts-"))
    try {
      const tsPath = join(dir, "input.ts")
      writeFileSync(tsPath, source, "utf8")
      const compiled = await compileTsFile(tsPath, options)
      return {
        artifacts: compiled.artifacts,
        rawJson: compiled.rawArtifactsJson,
      }
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  },
  async fromIr(artifacts, rawJson, options) {
    assertLosslessForJsPrinting(rawJson, "ts")
    const file = sanitizeVirtualNornFile(options.file)
    const norn = formatNorn(printIrToNorn(artifacts), file)
    const ast = parseNorn(norn, file)
    return emitTs(ast).code
  },
}

export const irAdapter: DslAdapter = {
  id: "ir",
  extensions: [".json"],
  async toIr(source) {
    const artifacts = validateEnvelopeArray(source)
    return {
      artifacts,
      rawJson: source,
    }
  },
  async fromIr(_artifacts, rawJson) {
    return rawJson.endsWith("\n") ? rawJson : `${rawJson}\n`
  },
}

function readUniformScope(
  envelopes: readonly Record<string, unknown>[],
): { readonly org?: string; readonly env?: string } {
  try {
    return extractEnvelopeScope(envelopes)
  } catch (err) {
    throw new NornLangError([
      {
        code: "NORN-LANG-CONVERT-SCOPE-CONFLICT",
        severity: "error",
        message: err instanceof Error ? err.message : String(err),
        span: ZERO_SPAN,
      },
    ])
  }
}

const BUILTIN_ADAPTERS: ReadonlyMap<string, DslAdapter> = new Map([
  ["norn", nornAdapter],
  ["ts", tsAdapter],
  ["ir", irAdapter],
])

export class ConvertHub {
  private readonly adapters = new Map<string, DslAdapter>()

  register(adapter: DslAdapter): void {
    const id = adapter.id.trim().toLowerCase()
    if (id.length === 0) {
      throw new NornLangError([
        {
          code: "NORN-LANG-CONVERT-ADAPTER",
          severity: "error",
          message: "adapter id must be a non-empty string",
          span: ZERO_SPAN,
        },
      ])
    }
    const builtin = BUILTIN_ADAPTERS.get(id)
    if (builtin !== undefined && adapter !== builtin) {
      throw new NornLangError([
        {
          code: "NORN-LANG-CONVERT-ADAPTER",
          severity: "error",
          message: `cannot override built-in DSL adapter '${id}'`,
          span: ZERO_SPAN,
        },
      ])
    }
    if (this.adapters.has(id)) {
      throw new NornLangError([
        {
          code: "NORN-LANG-CONVERT-ADAPTER",
          severity: "error",
          message: `DSL adapter '${id}' is already registered`,
          span: ZERO_SPAN,
        },
      ])
    }
    const seenExts = new Set<string>()
    for (const ext of adapter.extensions) {
      const lowerExt = ext.toLowerCase()
      if (!/^\.[a-z0-9]+$/.test(lowerExt)) {
        throw new NornLangError([
          {
            code: "NORN-LANG-CONVERT-ADAPTER",
            severity: "error",
            message: `invalid DSL adapter extension '${ext}' (expected '.<alnum>')`,
            span: ZERO_SPAN,
          },
        ])
      }
      if (seenExts.has(lowerExt)) {
        throw new NornLangError([
          {
            code: "NORN-LANG-CONVERT-ADAPTER",
            severity: "error",
            message: `duplicate extension '${ext}' in DSL adapter '${id}'`,
            span: ZERO_SPAN,
          },
        ])
      }
      seenExts.add(lowerExt)
      for (const [existingId, existing] of this.adapters) {
        if (existing.extensions.some((e) => e.toLowerCase() === lowerExt)) {
          throw new NornLangError([
            {
              code: "NORN-LANG-CONVERT-ADAPTER",
              severity: "error",
              message: `extension '${ext}' is already claimed by DSL adapter '${existingId}'`,
              span: ZERO_SPAN,
            },
          ])
        }
      }
    }
    this.adapters.set(id, adapter)
  }

  get(id: string): DslAdapter | undefined {
    return this.adapters.get(id.trim().toLowerCase())
  }

  list(): readonly string[] {
    return [...this.adapters.keys()].sort()
  }

  inferFromExtension(filePath: string): string | undefined {
    const lower = filePath.toLowerCase()
    for (const [id, adapter] of this.adapters) {
      if (adapter.extensions.some((ext) => lower.endsWith(ext.toLowerCase()))) {
        return id
      }
    }
    return undefined
  }

  async convert(req: ConvertRequest): Promise<ConvertResult> {
    const fromId = req.from.trim().toLowerCase()
    const toId = req.to.trim().toLowerCase()
    const fromAdapter = this.adapters.get(fromId)
    if (fromAdapter === undefined) {
      throw new NornLangError([
        {
          code: "NORN-LANG-CONVERT-ADAPTER",
          severity: "error",
          message: `unknown source DSL adapter '${req.from}' (registered: ${this.list().join(", ")})`,
          span: ZERO_SPAN,
        },
      ])
    }
    const toAdapter = this.adapters.get(toId)
    if (toAdapter === undefined) {
      throw new NornLangError([
        {
          code: "NORN-LANG-CONVERT-ADAPTER",
          severity: "error",
          message: `unknown target DSL adapter '${req.to}' (registered: ${this.list().join(", ")})`,
          span: ZERO_SPAN,
        },
      ])
    }

    const baseOpts: ConvertOptions = req.options ?? {}
    const inputIr = await fromAdapter.toIr(req.source, baseOpts)
    const inputArtifacts = validateEnvelopeArray(inputIr.rawJson)
    const inputHash = semanticSetHashFromJson(inputIr.rawJson)
    const inputDefHashes = definitionHashesFromJson(inputIr.rawJson)
    const inputScope = readUniformScope(inputArtifacts)

    if (
      (baseOpts.org !== undefined && baseOpts.org !== inputScope.org) ||
      (baseOpts.env !== undefined && baseOpts.env !== inputScope.env)
    ) {
      throw new NornLangError([
        {
          code: "NORN-LANG-CONVERT-SCOPE-CONFLICT",
          severity: "error",
          message: `requested scope (${baseOpts.org ?? "*"}/${baseOpts.env ?? "*"}) conflicts with source IR scope (${inputScope.org ?? "*"}/${inputScope.env ?? "*"})`,
          span: ZERO_SPAN,
        },
      ])
    }

    const effectiveScope: { readonly org?: string; readonly env?: string } = {
      ...(inputScope.org !== undefined ? { org: inputScope.org } : baseOpts.org !== undefined ? { org: baseOpts.org } : {}),
      ...(inputScope.env !== undefined ? { env: inputScope.env } : baseOpts.env !== undefined ? { env: baseOpts.env } : {}),
    }
    const scopedOpts: ConvertOptions = {
      ...baseOpts,
      ...effectiveScope,
    }

    const output = await toAdapter.fromIr(inputArtifacts, inputIr.rawJson, scopedOpts)
    const verifiedIr = await toAdapter.toIr(output, scopedOpts)
    const verifiedArtifacts = validateEnvelopeArray(verifiedIr.rawJson)
    const verifiedHash = semanticSetHashFromJson(verifiedIr.rawJson)
    const verifiedDefHashes = definitionHashesFromJson(verifiedIr.rawJson)
    const verifiedScope = readUniformScope(verifiedArtifacts)

    if (
      verifiedHash !== inputHash ||
      !mapsEqual(verifiedDefHashes, inputDefHashes) ||
      verifiedScope.org !== inputScope.org ||
      verifiedScope.env !== inputScope.env
    ) {
      throw new NornLangError([
        {
          code: "NORN-LANG-CONVERT-MISMATCH",
          severity: "error",
          message: `verified conversion ${fromId} -> ${toId} semantic hash mismatch: expected ${inputHash}, got ${verifiedHash}`,
          span: ZERO_SPAN,
        },
      ])
    }

    return {
      from: fromId,
      to: toId,
      output,
      semanticHash: inputHash,
      definitionHashes: inputDefHashes,
      verified: true,
      scope: verifiedScope,
    }
  }
}

export function createDefaultConvertHub(): ConvertHub {
  const hub = new ConvertHub()
  hub.register(nornAdapter)
  hub.register(tsAdapter)
  hub.register(irAdapter)
  return hub
}

const DEFAULT_HUB = createDefaultConvertHub()

export function convertSource(req: ConvertRequest): Promise<ConvertResult> {
  return DEFAULT_HUB.convert(req)
}
