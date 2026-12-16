import { Schema } from "effect"
import type { MaskedField, OptimisticPreview, Refusal, RevealPrompt } from "../v2/hooks.ts"

/** Required fields: `actionId`, `ids`, `input`, `idempotencyKey`. */
export interface LocalActionMsg {
  readonly actionId: string
  readonly ids: Readonly<Record<string, string>>
  readonly input: Readonly<Record<string, unknown>>
  readonly idempotencyKey: string
}

/** Required fields: `claims`, `signature`. */
export interface CapabilityToken {
  readonly claims: {
    readonly actor: string
    readonly kind: string
    readonly roles: ReadonlyArray<string>
    readonly actionId: string
    readonly object: { readonly objectType: string; readonly key: string } | null
    readonly scope: Readonly<Record<string, string>>
    readonly decision: "allow" | "deny"
    readonly issuedMs: number
    readonly expiresMs: number
    readonly nonce: string
    readonly policyHash: string
  }
  readonly signature: string
}

/** Required fields: `canRun`, `refusal`, `maskedFields`, `revealPrompt`, `optimisticPreview`. */
export interface LocalPreflight {
  readonly canRun: boolean
  readonly refusal: Refusal | null
  readonly maskedFields: ReadonlyArray<MaskedField>
  readonly revealPrompt: RevealPrompt | null
  readonly optimisticPreview: OptimisticPreview<Readonly<Record<string, Readonly<Record<string, unknown>>>>> | null
}

/** Required fields: `code`, `category`, `summary`, `fix`, `law`, `subject`, `retryable`. */
export interface Explanation {
  readonly code: string
  readonly category: string
  readonly summary: string
  readonly fix: string
  readonly law: string | null
  readonly subject: string | null
  readonly retryable: boolean
}

/** Required fields: `preflight`, `explain`, `apply`. */
export interface LocalCell {
  readonly preflight: (msg: LocalActionMsg, token: CapabilityToken | null, nowMs: number) => LocalPreflight
  readonly explain: (refusal: Refusal) => Explanation
  readonly apply: (delta: unknown) => void
}

/** Required fields: `loadSnapshot`, `preflight`, `explain`. */
export interface CellWasm<Cell extends { apply: (delta: string) => void }> {
  readonly loadSnapshot: (definitions: string, snapshot: string) => Cell
  readonly preflight: (msg: string, cell: Cell, nowMs: bigint, token?: string) => string
  readonly explain: (refusal: string) => string
}

const decodeJson = Schema.decodeUnknownSync(Schema.fromJsonString(Schema.Unknown))
const text = (value: unknown): string => (typeof value === "string" ? value : JSON.stringify(value))

export function wasmLocalCell<Cell extends { apply: (delta: string) => void }>(wasm: CellWasm<Cell>, definitions: unknown, snapshot: unknown): LocalCell {
  const cell = wasm.loadSnapshot(text(definitions), text(snapshot))
  return {
    preflight: (msg, token, nowMs) =>
      decodeJson(wasm.preflight(JSON.stringify(msg), cell, BigInt(Math.max(0, Math.floor(nowMs))), token === null ? undefined : JSON.stringify(token))) as LocalPreflight,
    explain: (refusal) => decodeJson(wasm.explain(JSON.stringify(refusal))) as Explanation,
    apply: (delta) => cell.apply(text(delta)),
  }
}
