import type { MaskedField, OptimisticPreview, Refusal, RevealPrompt } from "../v2/hooks.ts"

export interface LocalActionMsg {
  readonly actionId: string
  readonly ids: Readonly<Record<string, string>>
  readonly input: Readonly<Record<string, unknown>>
  readonly idempotencyKey: string
}

export interface LocalPreflight {
  readonly canRun: boolean
  readonly refusal: Refusal | null
  readonly maskedFields: ReadonlyArray<MaskedField>
  readonly revealPrompt: RevealPrompt | null
  readonly optimisticPreview: OptimisticPreview<Readonly<Record<string, Readonly<Record<string, unknown>>>>> | null
}

export interface Explanation {
  readonly code: string
  readonly category: string
  readonly summary: string
  readonly fix: string
  readonly law: string | null
  readonly subject: string | null
  readonly retryable: boolean
}

export interface LocalCell {
  readonly preflight: (msg: LocalActionMsg) => LocalPreflight
  readonly explain: (refusal: Refusal) => Explanation
  readonly apply: (delta: unknown) => void
}

export interface CellWasm<Cell extends { apply: (delta: string) => void }> {
  readonly loadSnapshot: (definitions: string, snapshot: string) => Cell
  readonly preflight: (msg: string, cell: Cell) => string
  readonly explain: (refusal: string) => string
}

const text = (value: unknown): string => (typeof value === "string" ? value : JSON.stringify(value))

export function wasmLocalCell<Cell extends { apply: (delta: string) => void }>(wasm: CellWasm<Cell>, definitions: unknown, snapshot: unknown): LocalCell {
  const cell = wasm.loadSnapshot(text(definitions), text(snapshot))
  return {
    preflight: (msg) => JSON.parse(wasm.preflight(JSON.stringify(msg), cell)) as LocalPreflight,
    explain: (refusal) => JSON.parse(wasm.explain(JSON.stringify(refusal))) as Explanation,
    apply: (delta) => cell.apply(text(delta)),
  }
}
