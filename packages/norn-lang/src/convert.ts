import { mkdtempSync, rmSync, writeFileSync } from "node:fs"
import { tmpdir } from "node:os"
import { join } from "node:path"
import { emitTs } from "./emit_ts.ts"
import { formatNorn } from "./fmt.ts"
import {
  definitionHashesFromJson,
  extractEnvelopeScope,
  semanticSetHashFromJson,
} from "./hash.ts"
import { parseNorn } from "./parser.ts"
import { printIrToNorn } from "./print_ir.ts"
import { compileNorn, compileTsFile, type RunOptions } from "./runner.ts"
import { NornLangError, type Span } from "./span.ts"
import { validateConfinedTsSource } from "./visual_bridge.ts"

const ZERO_SPAN: Span = { file: "<convert>", start: 0, end: 0, line: 1, col: 1, endLine: 1, endCol: 1 }

export interface ConvertOptions extends RunOptions {
  readonly confineImports?: boolean
}

export interface AdapterIrOutput {
  readonly artifacts: readonly Record<string, unknown>[]
  readonly rawJson: string
  readonly semanticHash: string
  readonly definitionHashes: ReadonlyMap<string, string>
  readonly scope: { readonly org?: string; readonly env?: string }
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

export const nornAdapter: DslAdapter = {
  id: "norn",
  extensions: [".norn"],
  async toIr(source, options) {
    const file = options.file ?? "<convert>.norn"
    const compiled = await compileNorn(source, { ...options, file })
    return {
      artifacts: compiled.artifacts,
      rawJson: compiled.rawArtifactsJson,
      semanticHash: compiled.semanticHash,
      definitionHashes: compiled.definitionHashes,
      scope: extractEnvelopeScope(compiled.artifacts),
    }
  },
  async fromIr(artifacts, _rawJson, options) {
    const file = options.file ?? "<convert>.norn"
    return formatNorn(printIrToNorn(artifacts), file)
  },
}

export const tsAdapter: DslAdapter = {
  id: "ts",
  extensions: [".ts"],
  async toIr(source, options) {
    if (options.confineImports === true) {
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
        semanticHash: compiled.semanticHash,
        definitionHashes: compiled.definitionHashes,
        scope: extractEnvelopeScope(compiled.artifacts),
      }
    } finally {
      rmSync(dir, { recursive: true, force: true })
    }
  },
  async fromIr(artifacts, _rawJson, options) {
    const file = options.file ?? "<convert>.norn"
    const norn = formatNorn(printIrToNorn(artifacts), file)
    const ast = parseNorn(norn, file)
    return emitTs(ast).code
  },
}

export const irAdapter: DslAdapter = {
  id: "ir",
  extensions: [".json"],
  async toIr(source) {
    const semanticHash = semanticSetHashFromJson(source)
    const defHashes = definitionHashesFromJson(source)
    const parsed = JSON.parse(source) as unknown
    if (!Array.isArray(parsed)) {
      throw new NornLangError([
        {
          code: "NORN-LANG-CONVERT-INVALID-IR",
          severity: "error",
          message: "IR JSON must be an array of artifact envelopes",
          span: ZERO_SPAN,
        },
      ])
    }
    const artifacts = parsed as Record<string, unknown>[]
    return {
      artifacts,
      rawJson: source,
      semanticHash,
      definitionHashes: defHashes,
      scope: extractEnvelopeScope(artifacts),
    }
  },
  async fromIr(_artifacts, rawJson) {
    return rawJson.endsWith("\n") ? rawJson : `${rawJson}\n`
  },
}

export class ConvertHub {
  private readonly adapters = new Map<string, DslAdapter>()

  register(adapter: DslAdapter): void {
    const id = adapter.id.trim().toLowerCase()
    if (id.length === 0) {
      throw new Error("adapter id must be a non-empty string")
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
    const effectiveScope: { readonly org?: string; readonly env?: string } = {
      ...(baseOpts.org !== undefined
        ? { org: baseOpts.org }
        : inputIr.scope.org !== undefined
          ? { org: inputIr.scope.org }
          : {}),
      ...(baseOpts.env !== undefined
        ? { env: baseOpts.env }
        : inputIr.scope.env !== undefined
          ? { env: inputIr.scope.env }
          : {}),
    }
    const scopedOpts: ConvertOptions = {
      ...baseOpts,
      ...effectiveScope,
    }

    const output = await toAdapter.fromIr(inputIr.artifacts, inputIr.rawJson, scopedOpts)
    const verifiedIr = await toAdapter.toIr(output, scopedOpts)

    if (
      verifiedIr.semanticHash !== inputIr.semanticHash ||
      !mapsEqual(verifiedIr.definitionHashes, inputIr.definitionHashes)
    ) {
      throw new NornLangError([
        {
          code: "NORN-LANG-CONVERT-MISMATCH",
          severity: "error",
          message: `verified conversion ${fromId} -> ${toId} semantic hash mismatch: expected ${inputIr.semanticHash}, got ${verifiedIr.semanticHash}`,
          span: ZERO_SPAN,
        },
      ])
    }

    return {
      from: fromId,
      to: toId,
      output,
      semanticHash: inputIr.semanticHash,
      definitionHashes: inputIr.definitionHashes,
      verified: true,
      scope: effectiveScope,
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
