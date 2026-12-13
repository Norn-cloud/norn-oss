import { Schema } from "effect"
/**
 * The stable headless action hook contract a UI binds to (`useNornAction`), framework-free so
 * React hooks and Effect UI `Cmd`/`Sub` adapters share it. The browser preflight is optimistic;
 * the server cell decides and its receipt is final.
 */
import type { Proof } from "./brand.ts"

/** What the caller can do about a refusal (`norn/refusal@2` `category`). */
export type RefusalCategory = "visibility" | "permission" | "precondition" | "conflict" | "invalid" | "limit" | "internal"

/** Structured refusal evidence: the governing law, the refused subject and its typed operands. */
export interface RefusalReason {
  readonly law: string
  readonly subject: string
  readonly values: Readonly<Record<string, unknown>>
  readonly pin?: unknown
}

/** One checker finding, pointing into the submitted document. */
export interface RefusalDiagnostic {
  readonly code: string
  readonly severity: "error" | "warning" | "info"
  readonly message: string
  readonly law?: string | null
  readonly span: { readonly pointer: string } | null
  readonly witness?: Readonly<Record<string, unknown>>
}

/** A `norn/refusal@2` projection. */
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

/** How the server projected a marked value for this viewer (`NornMaskMode`). */
export type MaskMode = "pseudonym" | "redacted" | "null" | "last-n" | "refuse"

/** An input or output field the viewer sees masked under `marking`. */
export interface MaskedField {
  readonly pointer: string
  readonly marking: string
  readonly revealable: boolean
  /** The projection applied; `refuse` means the value was left out. */
  readonly mode?: MaskMode
}

/**
 * A marked property's value: revealed to this viewer, or masked under its markings, holding the
 * non-null projection the server sent (`"[REDACTED]"`, a pseudonym) unchecked when there was one.
 */
export type Masked<T> =
  | { readonly masked: false; readonly value: T }
  | {
      readonly masked: true
      readonly markings: ReadonlyArray<string>
      readonly mode?: MaskMode
      readonly revealable: boolean
      readonly projected?: unknown
    }

/** A marked value the viewer may read. */
export const revealed = <T>(value: T): Masked<T> => ({ masked: false, value })

/** A marked value the server masked; `mode` and `projected` are kept only when known. */
export const maskedValue = <T>(markings: ReadonlyArray<string>, revealable: boolean, mode?: MaskMode, projected?: unknown): Masked<T> => ({
  masked: true,
  markings,
  revealable,
  ...(mode === undefined ? {} : { mode }),
  ...(projected === undefined ? {} : { projected }),
})

const masked = Schema.is(Schema.Struct({ masked: Schema.Literal(true) }))

/** Whether `value` is masked for this viewer. */
export const isMasked = <T>(value: Masked<T>): value is Extract<Masked<T>, { readonly masked: true }> => masked(value)

/** A pending request to reveal a masked field for a declared purpose. */
export interface RevealPrompt {
  readonly pointer: string
  readonly marking: string
  readonly purposes: ReadonlyArray<string>
}

/** One property the optimistic preview would change. */
export interface PreviewChange {
  readonly objectType: string
  readonly objectId: string
  readonly property: string
  readonly before: unknown
  readonly after: unknown
}

/** The local preflight's predicted result, pending the server cell's receipt. */
export interface OptimisticPreview<Out> {
  readonly status: "pending"
  readonly output: Out
  readonly changes: ReadonlyArray<PreviewChange>
  /** `norn-checker/receipt@2` hash of the definitions the preflight ran. */
  readonly checkerReceipt: string
}

/** The approval decision a parked call waits on (`POST /v1/decisions/{id}:decide`). */
export interface PendingDecision {
  readonly id: string
  readonly expiresAtMs: number
}

/**
 * The server cell's answer. `committed` and `replayed` are final; `pending` means an approval
 * gate parked the call with nothing committed, and its `refusal` (`approval.pending`) says so
 * for views that only read `ok`.
 */
export type SubmitResult<Out> =
  | { readonly ok: true; readonly status: "committed" | "replayed"; readonly output: Out; readonly receiptHash: string }
  | { readonly ok: false; readonly status: "pending"; readonly decision: PendingDecision; readonly refusal: Refusal }
  | { readonly ok: false; readonly status: "refused"; readonly refusal: Refusal }

/** Per-submit options; a caller-supplied key makes a resubmit replay instead of commit twice. */
export interface SubmitOptions {
  readonly idempotencyKey?: string
}

export type Settlement<Out> =
  | { readonly status: "pending"; readonly idempotencyKey: string }
  | { readonly status: "committed"; readonly receiptHash: string; readonly output: Out; readonly previewMatched: boolean | null }
  | { readonly status: "refused"; readonly refusal: Refusal }
  | { readonly status: "unknown"; readonly idempotencyKey: string; readonly message: string }

/** Witness that the preflight admitted action `Id`; only a runnable hook state carries one. */
export type RunProof<Id extends string> = Proof<`run:${Id}`>

/** A typed reference to one action's input and output. */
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

/**
 * What `useNornAction(action)` exposes. `submit` exists only while `canRun` holds, and it
 * demands the run proof of the same action, so an unchecked submit does not type-check.
 */
export type ActionHookState<In, Out, Id extends string = string> =
  | (HookFields<Out> & {
      readonly canRun: true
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

/** The hook signature framework adapters implement. */
export type UseNornAction = <Id extends string, In, Out>(action: ActionRef<Id, In, Out>) => ActionHookState<In, Out, Id>

/** Effect UI `Sub` messages a hook adapter emits. */
export type ActionMsg<In, Out, Id extends string = string> =
  | { readonly _tag: "ActionStateChanged"; readonly actionId: Id; readonly state: ActionHookState<In, Out, Id> }
  | { readonly _tag: "ActionSettled"; readonly actionId: Id; readonly result: SubmitResult<Out> }

/** The Effect UI `Cmd` that submits a checked action. */
export interface SubmitActionCmd<Id extends string, In> {
  readonly _tag: "SubmitAction"
  readonly actionId: Id
  readonly input: In
  readonly proof: RunProof<Id>
}
