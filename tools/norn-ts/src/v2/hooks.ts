import { Schema } from "effect"
import type { Proof } from "./brand.ts"

export type RefusalCategory = "visibility" | "permission" | "precondition" | "conflict" | "invalid" | "limit" | "internal"

/** Required fields: `law`, `subject`, `values`. Optional fields: `pin`. */
export interface RefusalReason {
  readonly law: string
  readonly subject: string
  readonly values: Readonly<Record<string, unknown>>
  readonly pin?: unknown
}

/** Required fields: `code`, `severity`, `message`, `span`. Optional fields: `law`, `witness`. */
export interface RefusalDiagnostic {
  readonly code: string
  readonly severity: "error" | "warning" | "info"
  readonly message: string
  readonly law?: string | null
  readonly span: { readonly pointer: string } | null
  readonly witness?: Readonly<Record<string, unknown>>
}

/** Required fields: `format`, `retryable`, `reason`, `code`, `category`, `message`, `explanation`. Optional fields: `diagnostics`, `decidedAt`, `incidentId`, `restatement`, `restatementSha256`. */
export interface Refusal {
  readonly format: "norn/refusal@2"
  readonly retryable: boolean
  readonly reason: RefusalReason | null
  readonly code: string
  readonly category: RefusalCategory
  readonly message: string
  readonly explanation: string
  readonly diagnostics?: ReadonlyArray<RefusalDiagnostic>
  readonly decidedAt?: string
  readonly incidentId?: string
  readonly restatement?: string
  readonly restatementSha256?: string
}

export type MaskMode = "pseudonym" | "redacted" | "null" | "last-n" | "refuse"

/** Required fields: `pointer`, `marking`, `revealable`. Optional fields: `mode`. */
export interface MaskedField {
  readonly pointer: string
  readonly marking: string
  readonly revealable: boolean
  readonly mode?: MaskMode
}

export type Masked<T> =
  | { readonly masked: false; readonly value: T }
  | {
      readonly masked: true
      readonly markings: ReadonlyArray<string>
      readonly mode?: MaskMode
      readonly revealable: boolean
      readonly projected?: unknown
    }

export const revealed = <T>(value: T): Masked<T> => ({ masked: false, value })

export const maskedValue = <T>(markings: ReadonlyArray<string>, revealable: boolean, mode?: MaskMode, projected?: unknown): Masked<T> => ({
  masked: true,
  markings,
  revealable,
  ...(mode === undefined ? {} : { mode }),
  ...(projected === undefined ? {} : { projected }),
})

const masked = Schema.is(Schema.Struct({ masked: Schema.Literal(true) }))

export const isMasked = <T>(value: Masked<T>): value is Extract<Masked<T>, { readonly masked: true }> => masked(value)

/** Required fields: `pointer`, `marking`, `purposes`. */
export interface RevealPrompt {
  readonly pointer: string
  readonly marking: string
  readonly purposes: ReadonlyArray<string>
}

/** Required fields: `objectType`, `objectId`, `property`, `before`, `after`. */
export interface PreviewChange {
  readonly objectType: string
  readonly objectId: string
  readonly property: string
  readonly before: unknown
  readonly after: unknown
}

/** Required fields: `status`, `output`, `changes`, `checkerReceipt`. */
export interface OptimisticPreview<Out> {
  readonly status: "pending"
  readonly output: Out
  readonly changes: ReadonlyArray<PreviewChange>
  readonly checkerReceipt: string
}

/** Required fields: `id`, `expiresAtMs`. */
export interface PendingDecision {
  readonly id: string
  readonly expiresAtMs: number
}

export type SubmitResult<Out> =
  | { readonly ok: true; readonly status: "accepted" | "committed" | "replayed"; readonly output: Out; readonly receiptHash: string }
  | { readonly ok: false; readonly status: "pending"; readonly decision: PendingDecision; readonly refusal: Refusal }
  | { readonly ok: false; readonly status: "refused"; readonly refusal: Refusal }

/** Optional fields: `idempotencyKey`, `openResult`. */
export interface SubmitOptions {
  readonly idempotencyKey?: string
  readonly openResult?: string
}

export type Settlement<Out> =
  | { readonly status: "pending"; readonly idempotencyKey: string }
  | { readonly status: "accepted" | "committed"; readonly receiptHash: string; readonly output: Out; readonly previewMatched: boolean | null }
  | { readonly status: "refused"; readonly refusal: Refusal }
  | { readonly status: "unknown"; readonly idempotencyKey: string; readonly message: string }

export type RunProof<Id extends string> = Proof<`run:${Id}`>

/** Required fields: `actionId`. Optional fields: `io`. */
export interface ActionRef<Id extends string, In, Out> {
  readonly actionId: Id
  readonly io?: { readonly input: In; readonly output: Out }
}

interface HookFields<Out> {
  readonly maskedFields: ReadonlyArray<MaskedField>
  readonly revealPrompt: RevealPrompt | null
  readonly optimisticPreview: OptimisticPreview<Out> | null
  readonly settlement: Settlement<Out> | null
}

export type ActionHookState<In, Out, Id extends string = string> =
  | (HookFields<Out> & {
      readonly canRun: true
      readonly recoverReceipt?: () => Promise<SubmitResult<Out>>
      readonly refusal: null
      readonly proof: RunProof<Id>
      readonly submit: (input: In, proof: RunProof<Id>, options?: SubmitOptions) => Promise<SubmitResult<Out>>
    })
  | (HookFields<Out> & {
      readonly canRun: false
      readonly refusal: Refusal
      readonly proof: null
      readonly submit: null
    })

export type UseNornAction = <Id extends string, In, Out>(action: ActionRef<Id, In, Out>) => ActionHookState<In, Out, Id>

export type ActionMsg<In, Out, Id extends string = string> =
  | { readonly _tag: "ActionStateChanged"; readonly actionId: Id; readonly state: ActionHookState<In, Out, Id> }
  | { readonly _tag: "ActionSettled"; readonly actionId: Id; readonly result: SubmitResult<Out> }

/** Required fields: `_tag`, `actionId`, `input`, `proof`. */
export interface SubmitActionCmd<Id extends string, In> {
  readonly _tag: "SubmitAction"
  readonly actionId: Id
  readonly input: In
  readonly proof: RunProof<Id>
}
