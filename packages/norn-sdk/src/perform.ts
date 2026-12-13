import { ValidationError } from "./validation.ts"
import { Cause, Data, Effect, Exit, Result } from "effect"
import { canonicalJson } from "./norn1.ts"
export { canonicalJson } from "./norn1.ts"

/** Domain separator of `norn_ir::function::output_manifest_digest`. */
export const OUTPUT_MANIFEST_DOMAIN = "norn.function/output-manifest/v1\0"

/** Maximum canonical UTF-8 byte length of a `SuccessOutcome.summary` (32 KiB). */
export const MAX_RECEIPT_SUMMARY_BYTES = 32 * 1024

/** Content digest (`sha256:<64 lower-case hex>`). */
export type Digest = `sha256:${string}`

/** Scalar runtime values allowed in `FunctionInvocation.inputs` and `summary`. */
export type RuntimeValue = null | boolean | number | RawJSON | string | readonly RuntimeValue[] | { readonly [key: string]: RuntimeValue }

/** Closed record of runtime values (`RuntimeObject` in `norn-ir`). */
export type RuntimeObject = { readonly [key: string]: RuntimeValue }

export interface RunRef {
  readonly runId: string
  readonly generation: number
}

export interface BlobRef {
  readonly digest: Digest
  readonly mediaType: string
  readonly sizeBytes: number
}

export interface OutputRef {
  readonly name: string
  readonly digest: Digest
  readonly mediaType: string
  readonly sizeBytes: number
}

export interface Fencing {
  readonly token: string
  readonly issuedAtMillis: number
}

/** Dispatched `norn.function/v1` invocation delivered from a cell's outbox. */
export interface FunctionInvocationEnvelope<I extends RuntimeObject = RuntimeObject> {
  readonly tenant: string
  readonly world: string
  readonly commandId: string
  readonly run: RunRef
  readonly attempt: number
  /** Invocation content digest (`FunctionInvocation::content_digest`). */
  readonly dispatch: Digest
  /** Immutable FunctionManifest digest. */
  readonly manifest: Digest
  /** Immutable input-identity digest (`FunctionInvocation::input_identity`). */
  readonly inputIdentity: Digest
  /** Dependency-token digest (`RelevantStateToken::digest`). */
  readonly dependencyToken: Digest
  readonly inputs: I
  readonly blobs?: Readonly<Record<string, BlobRef>>
  readonly deadlineMillis: number
  readonly fencing: Fencing
}

export interface SuccessOutcome {
  readonly outputManifest: Digest
  readonly outputs: readonly OutputRef[]
  readonly summary: RuntimeObject
}

export interface FailureOutcome {
  readonly code: string
  readonly detail: RuntimeObject
}

export type ExhaustedResource = "cpu" | "memory" | "output" | "wall"

/** Wire-identical encoding of `norn_ir::function::FunctionOutcome`. */
export type FunctionOutcome =
  | { readonly success: SuccessOutcome }
  | { readonly failure: FailureOutcome }
  | { readonly resource_exhausted: { readonly resource: ExhaustedResource } }
  | { readonly deadline_exceeded: Record<string, never> }
  | { readonly cancelled: Record<string, never> }

export interface ExecutionProvenance {
  readonly executor: string
  readonly placement: string
  readonly runtime: Digest
}

export interface ResourceUse {
  readonly cpuMillis: number
  readonly wallMillis: number
  readonly peakMemoryBytes: number
  readonly outputBytes: number
  readonly fuel: number | null
}

export type CacheOrigin =
  | { readonly miss: Record<string, never> }
  | { readonly hit: { readonly actionKey: Digest } }

/** Wire-identical encoding of `norn_ir::function::FunctionReceipt`. */
export interface FunctionReceipt {
  readonly commandId: string
  readonly run: RunRef
  readonly attempt: number
  readonly dispatch: Digest
  readonly manifest: Digest
  readonly executionProfile: Digest
  readonly inputIdentity: Digest
  readonly dependencyToken: Digest
  readonly outcome: FunctionOutcome
  readonly provenance: ExecutionProvenance
  readonly resources: ResourceUse
  readonly cache: CacheOrigin
}

/** Context passed to a performer function; `operationId` is the stable idempotency key. */
export interface PerformerContext {
  readonly operationId: string
  readonly tenant: string
  readonly world: string
  readonly run: RunRef
  readonly attempt: number
  readonly deadlineMillis: number
  readonly fencing: Fencing
  readonly blobs: Readonly<Record<string, BlobRef>>
  readonly signal: AbortSignal
}

/** Performer return value: either a plain summary object or explicit outputs + summary. */
export type PerformerReturn<O extends RuntimeObject = RuntimeObject> =
  | O
  | { readonly summary: O; readonly outputs: readonly OutputRef[] }

/**
 * Terminal domain failure thrown by a performer (becomes `FunctionOutcome.failure`).
 * Any other thrown error is treated as a transient crash so the cell's durable
 * alarm retries the invocation with the same `operationId`.
 */
export class PerformerError extends Data.TaggedError("PerformerError")<{ message: string }> {
  readonly code: string
  readonly detail: RuntimeObject

  constructor(code: string, detail: RuntimeObject = {}, message?: string) {
    super({ message: message ?? code })
    this.name = "PerformerError"
    this.code = code
    this.detail = detail
  }
}

export interface Performer<I extends RuntimeObject = RuntimeObject, O extends RuntimeObject = RuntimeObject> {
  readonly id: string
  readonly version: string
  readonly manifest: Digest
  readonly run: (input: I, ctx: PerformerContext) => Promise<PerformerReturn<O>>
}

/** Structural Effect v4 Exit shape (zero runtime dependency on `effect`). */
export type EffectExitLike<A, _E = unknown> =
  | { readonly _tag: "Success"; readonly value: A }
  | { readonly _tag: "Failure"; readonly cause: unknown }

/** Structural Effect v4 Runtime / ManagedRuntime shape (`runPromiseExit`). */
export interface EffectRuntimeLike<R = never> {
  readonly runPromiseExit: <A, E>(
    effect: EffectLike<A, E, R>,
    options?: { readonly signal?: AbortSignal },
  ) => Promise<EffectExitLike<A, E>>
}

/** Structural Effect v4 Effect shape (zero runtime dependency on `effect`). */
export interface EffectLike<A, E = never, R = never> {
  readonly [Symbol.iterator]?: unknown
  readonly _A?: () => A
  readonly _E?: () => E
  readonly _R?: () => R
}

export interface PerformerRegistryOptions {
  readonly executor: string
  readonly placement: string
  readonly runtimeDigest: Digest
  readonly executionProfileDigest: Digest
  readonly clock?: () => number
}

export interface DispatchOptions {
  readonly signal?: AbortSignal
}

export type PerformerDispatchResult =
  | { readonly kind: "receipt"; readonly receipt: FunctionReceipt }
  | { readonly kind: "refused"; readonly code: "perform.non_main_world" | "perform.unknown_manifest"; readonly message: string }
  | { readonly kind: "retryable_crash"; readonly retryable: true; readonly commandId: string; readonly error: unknown }

const DIGEST_RE = /^sha256:[0-9a-f]{64}$/
const textEncoder = new TextEncoder()

/** Returns whether `value` is a well-formed `sha256:<64 hex>` digest. */
export function isWellFormedDigest(value: string): value is Digest {
  return DIGEST_RE.test(value)
}

/** Computes `norn_ir::function::output_manifest_digest` using WebCrypto SHA-256. */
export function computeOutputManifestDigest(
  outputs: readonly OutputRef[],
  summary: RuntimeObject,
): Promise<Digest> {
  return Effect.runPromise(Effect.map(Effect.promise(() => {
    const payload = `${OUTPUT_MANIFEST_DOMAIN}${canonicalJson({ outputs, summary })}`
    return crypto.subtle.digest("SHA-256", textEncoder.encode(payload))
  }), hash => {
    const hex = Array.from(new Uint8Array(hash), b => b.toString(16).padStart(2, "0")).join("")
    return `sha256:${hex}` as const
  }))
}

/** Declares one plain async performer bound to its immutable `FunctionManifest` digest. */
export function definePerformer<I extends RuntimeObject, O extends RuntimeObject>(
  spec: Performer<I, O>,
): Performer<I, O> {
  return Result.getOrThrowWith(Result.gen(function* () {
    if (!isWellFormedDigest(spec.manifest)) {
      return yield* Result.fail(new TypeError(`performer ${spec.id} manifest must be sha256:<64 lower-case hex>`))
    }
    return spec
  }), error => error)
}

/**
 * Declares an Effect v4 performer without coupling `@norn/sdk` to a specific Effect
 * release. Tagged Effect failures (`Fail`) map to `FunctionOutcome.failure`;
 * interruptions map to `cancelled`; unexpected defects stay retryable crashes.
 */
export function defineEffectPerformer<I extends RuntimeObject, O extends RuntimeObject, E = unknown, R = never>(spec: {
  readonly id: string
  readonly version: string
  readonly manifest: Digest
  readonly runtime: EffectRuntimeLike<R>
  readonly run: (input: I, ctx: PerformerContext) => EffectLike<PerformerReturn<O>, E, R>
}): Performer<I, O> {
  return definePerformer({
    id: spec.id,
    version: spec.version,
    manifest: spec.manifest,
    run: (input, ctx) => Effect.runPromise(Effect.gen(function* () {
      const exit = yield* Effect.promise(() => spec.runtime.runPromiseExit(spec.run(input, ctx), { signal: ctx.signal }))
      if (exit._tag === "Success") return exit.value
      const failure = extractEffectFailure(exit.cause)
      if (failure.kind === "interrupt") return yield* new CancelledSignal()
      if (failure.kind === "fail") return yield* Effect.fail(toPerformerError(failure.error))
      return yield* Effect.die(failure.defect)
    })),
  })
}

class CancelledSignal extends Data.TaggedError("CancelledSignal")<{ message: string }> {
  constructor() {
    super({ message: "performer interrupted" })
    this.name = "CancelledSignal"
  }
}

function extractEffectFailure(cause: unknown):
  | { readonly kind: "fail"; readonly error: unknown }
  | { readonly kind: "interrupt" }
  | { readonly kind: "defect"; readonly defect: unknown } {
  if (cause !== null && typeof cause === "object") {
    const rec = cause as Record<string, unknown>
    // Effect v4 Cause has `reasons` array (Fail / Die / Interrupt); v3 has `_tag` tree.
    if (Array.isArray(rec.reasons)) {
      for (const reason of rec.reasons) {
        if (reason !== null && typeof reason === "object") {
          const r = reason as Record<string, unknown>
          if (r._tag === "Fail") return { kind: "fail", error: r.error }
          if (r._tag === "Interrupt") return { kind: "interrupt" }
          if (r._tag === "Die") return { kind: "defect", defect: r.defect }
        }
      }
    }
    if (rec._tag === "Fail") return { kind: "fail", error: rec.error }
    if (rec._tag === "Interrupt") return { kind: "interrupt" }
    if (rec._tag === "Die") return { kind: "defect", defect: rec.defect }
  }
  return { kind: "defect", defect: cause }
}

function toPerformerError(error: unknown): PerformerError {
  if (error instanceof PerformerError) return error
  if (error !== null && typeof error === "object") {
    const rec = error as Record<string, unknown>
    const code = typeof rec._tag === "string" && rec._tag.length > 0
      ? rec._tag
      : typeof rec.code === "string" && rec.code.length > 0
        ? rec.code
        : "perform.failed"
    const detail: Record<string, RuntimeValue> = {}
    for (const [k, v] of Object.entries(rec)) {
      if (k === "_tag" || k === "stack") continue
      if (isRuntimeValue(v)) detail[k] = v
    }
    const msg = typeof rec.message === "string" ? rec.message : code
    return new PerformerError(code, detail, msg)
  }
  return new PerformerError("perform.failed", typeof error === "string" ? { message: error } : {})
}

function isRuntimeValue(v: unknown): v is RuntimeValue {
  if (v === null || typeof v === "boolean" || typeof v === "string") return true
  if (typeof v === "number") return Number.isFinite(v)
  if (Array.isArray(v)) return v.every(isRuntimeValue)
  if (typeof v === "object") return Object.values(v as Record<string, unknown>).every(isRuntimeValue)
  return false
}

function splitPerformerReturn<O extends RuntimeObject>(
  result: PerformerReturn<O>,
): { readonly summary: RuntimeObject; readonly outputs: readonly OutputRef[] } {
  if (
    result !== null
    && typeof result === "object"
    && "summary" in result
    && "outputs" in result
    && Array.isArray(result.outputs)
    && typeof result.summary === "object"
    && result.summary !== null
  ) {
    return { summary: result.summary as RuntimeObject, outputs: result.outputs as readonly OutputRef[] }
  }
  return { summary: result as RuntimeObject, outputs: [] }
}

export interface PerformerRegistry {
  readonly execute: (
    envelope: FunctionInvocationEnvelope,
    options?: DispatchOptions,
  ) => Promise<PerformerDispatchResult>
  readonly hasManifest: (manifest: Digest) => boolean
}

export interface RegisteredPerformer {
  readonly id: string
  readonly version: string
  readonly manifest: Digest
  run(input: RuntimeObject, ctx: PerformerContext): Promise<PerformerReturn<RuntimeObject>>
}

/**
 * Creates the single durable dispatcher for a set of performers.
 * Every invocation goes through the same world, manifest, deadline, and receipt
 * contract; there is no ephemeral/non-durable execution mode.
 */
export function createPerformerRegistry(
  performers: readonly RegisteredPerformer[],
  options: PerformerRegistryOptions,
): PerformerRegistry {
  return Result.getOrThrowWith(Result.gen(function* () {
    const byManifest = new Map<Digest, RegisteredPerformer>()
    for (const performer of performers) {
      if (byManifest.has(performer.manifest)) {
        return yield* Result.fail(new ValidationError(`duplicate performer registered for manifest ${performer.manifest}`))
      }
      byManifest.set(performer.manifest, performer)
    }
    const now = options.clock ?? Date.now
    const provenance: ExecutionProvenance = {
      executor: options.executor,
      placement: options.placement,
      runtime: options.runtimeDigest,
    }

    function makeReceipt(
      envelope: FunctionInvocationEnvelope,
      outcome: FunctionOutcome,
      wallMillis: number,
      outputBytes: number,
    ): FunctionReceipt {
      return {
        commandId: envelope.commandId,
        run: envelope.run,
        attempt: envelope.attempt,
        dispatch: envelope.dispatch,
        manifest: envelope.manifest,
        executionProfile: options.executionProfileDigest,
        inputIdentity: envelope.inputIdentity,
        dependencyToken: envelope.dependencyToken,
        outcome,
        provenance,
        resources: {
          cpuMillis: 0,
          wallMillis: Math.max(0, Math.trunc(wallMillis)),
          peakMemoryBytes: 0,
          outputBytes,
          fuel: null,
        },
        cache: { miss: {} },
      }
    }

    return {
      hasManifest(manifest) {
        return byManifest.has(manifest)
      },

      execute: (envelope, dispatchOptions) => Effect.runPromise(Effect.gen(function* (): Effect.fn.Return<PerformerDispatchResult> {
        // Forks and historical worlds never perform external effects.
        if (envelope.world !== "main") {
          return {
            kind: "refused",
            code: "perform.non_main_world",
            message: `refused perform in non-main world ${JSON.stringify(envelope.world)}`,
          }
        }
        const performer = byManifest.get(envelope.manifest)
        if (!performer) {
          return {
            kind: "refused",
            code: "perform.unknown_manifest",
            message: `no performer registered for manifest ${envelope.manifest}`,
          }
        }

        const started = now()
        const remainingMs = envelope.deadlineMillis - started
        if (remainingMs <= 0) {
          return {
            kind: "receipt",
            receipt: makeReceipt(envelope, { deadline_exceeded: {} }, 0, 0),
          }
        }
        if (dispatchOptions?.signal?.aborted) {
          return {
            kind: "receipt",
            receipt: makeReceipt(envelope, { cancelled: {} }, 0, 0),
          }
        }

        const controller = new AbortController()
        let timedOut = false
        const interrupted = Effect.callback<never, CancelledSignal>(resume => {
          let timer: ReturnType<typeof setTimeout>
          const stop = () => {
            controller.abort(dispatchOptions?.signal?.reason)
            resume(Effect.fail(new CancelledSignal()))
          }
          function arm(delay: number): void {
            const maxDelay = 2_147_483_647
            timer = setTimeout(() => {
              if (delay > maxDelay && now() < envelope.deadlineMillis) {
                arm(envelope.deadlineMillis - now())
                return
              }
              timedOut = true
              controller.abort(new Error("deadline exceeded"))
              resume(Effect.fail(new CancelledSignal()))
            }, Math.min(delay, maxDelay))
          }
          arm(remainingMs)
          dispatchOptions?.signal?.addEventListener("abort", stop, { once: true })
          if (dispatchOptions?.signal?.aborted) stop()
          return Effect.sync(() => {
            clearTimeout(timer)
            dispatchOptions?.signal?.removeEventListener("abort", stop)
          })
        })

        const run = Effect.gen(function* (): Effect.fn.Return<{ outcome: FunctionOutcome; outputBytes: number }> {
          const raw = yield* Effect.promise(() => performer.run(envelope.inputs, {
            operationId: envelope.commandId,
            tenant: envelope.tenant,
            world: envelope.world,
            run: envelope.run,
            attempt: envelope.attempt,
            deadlineMillis: envelope.deadlineMillis,
            fencing: envelope.fencing,
            blobs: envelope.blobs ?? {},
            signal: controller.signal,
          }))
          controller.signal.throwIfAborted()
          const { summary, outputs } = splitPerformerReturn(raw)
          const summaryBytes = textEncoder.encode(canonicalJson(summary)).byteLength
          if (summaryBytes > MAX_RECEIPT_SUMMARY_BYTES) {
            return { outcome: { resource_exhausted: { resource: "output" } }, outputBytes: summaryBytes }
          }
          const outputManifest = yield* Effect.promise(() => computeOutputManifestDigest(outputs, summary))
          return { outcome: { success: { outputManifest, outputs, summary } }, outputBytes: summaryBytes }
        })

        function stopped(elapsed: number): FunctionOutcome | undefined {
          if (timedOut || elapsed >= remainingMs) {
            if (!controller.signal.aborted) controller.abort(new Error("deadline exceeded"))
            return { deadline_exceeded: {} }
          }
          if (controller.signal.aborted) return { cancelled: {} }
          return undefined
        }

        const exit = yield* Effect.exit(Effect.raceFirst(interrupted, run))
        const elapsed = now() - started
        const stop = stopped(elapsed)
        if (stop) return { kind: "receipt", receipt: makeReceipt(envelope, stop, elapsed, 0) }
        if (Exit.isSuccess(exit)) {
          return { kind: "receipt", receipt: makeReceipt(envelope, exit.value.outcome, elapsed, exit.value.outputBytes) }
        }
        const error = Cause.squash(exit.cause)
        if (error instanceof CancelledSignal) {
          return { kind: "receipt", receipt: makeReceipt(envelope, { cancelled: {} }, elapsed, 0) }
        }
        if (error instanceof PerformerError) {
          const outcome = { failure: { code: error.code, detail: error.detail } }
          const bytes = Result.try(() => textEncoder.encode(canonicalJson(error.detail)).byteLength)
          if (Result.isFailure(bytes)) {
            return { kind: "retryable_crash", retryable: true, commandId: envelope.commandId, error: bytes.failure }
          }
          return { kind: "receipt", receipt: makeReceipt(envelope, outcome, elapsed, bytes.success) }
        }
        return { kind: "retryable_crash", retryable: true, commandId: envelope.commandId, error }
      })),
    }
  }), error => error)
}
