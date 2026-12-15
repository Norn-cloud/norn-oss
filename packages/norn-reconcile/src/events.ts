/**
 * Typed Effect Schema event stream emitted during `plan`, `apply`, and `drift`,
 * plus failure-message extraction and test/actor event collection helpers.
 */
import { Cause, Context, Effect, Layer, Ref, Schema } from "effect"

export const PlanPhaseSchema = Schema.Literals(["loading-state", "computing-plan"])
export type PlanPhase = typeof PlanPhaseSchema.Type

export const PlanResourceActionSchema = Schema.Literals([
  "create",
  "update",
  "adopted",
  "replace",
  "noop",
  "delete",
  "orphaned",
  "run",
])
export type PlanResourceAction = typeof PlanResourceActionSchema.Type

export const ApplyResourceStatusSchema = Schema.Literals([
  "pending",
  "pre-creating",
  "creating",
  "created",
  "adopting",
  "adopted",
  "updating",
  "updated",
  "creating replacement",
  "deleting",
  "deleted",
  "orphaning",
  "orphaned",
  "running",
  "ran",
  "skipped",
  "fail",
])
export type ApplyResourceStatus = typeof ApplyResourceStatusSchema.Type

export const PlanPhaseEventSchema = Schema.Struct({
  kind: Schema.Literal("plan.phase"),
  phase: PlanPhaseSchema,
})

export const PlanResourceStartedEventSchema = Schema.Struct({
  kind: Schema.Literal("plan.resource.started"),
  fqn: Schema.String,
  resourceType: Schema.String,
})

export const PlanResourceFinishedEventSchema = Schema.Struct({
  kind: Schema.Literal("plan.resource.finished"),
  fqn: Schema.String,
  resourceType: Schema.String,
  action: PlanResourceActionSchema,
})

export const ApplyResourceStatusEventSchema = Schema.Struct({
  kind: Schema.Literal("apply.resource.status"),
  fqn: Schema.String,
  resourceType: Schema.String,
  status: ApplyResourceStatusSchema,
  message: Schema.optional(Schema.String),
})

export const ApplyResourceNoteEventSchema = Schema.Struct({
  kind: Schema.Literal("apply.resource.note"),
  fqn: Schema.String,
  resourceType: Schema.String,
  note: Schema.String,
})

export const ReconcileEventSchema = Schema.Union([
  PlanPhaseEventSchema,
  PlanResourceStartedEventSchema,
  PlanResourceFinishedEventSchema,
  ApplyResourceStatusEventSchema,
  ApplyResourceNoteEventSchema,
])

export type ReconcileEvent = typeof ReconcileEventSchema.Type

export interface EventSinkShape {
  readonly emit: (event: ReconcileEvent) => Effect.Effect<void>
}

export class EventSink extends Context.Service<EventSink, EventSinkShape>()(
  "@norn/reconcile/EventSink",
) {}

export const NoopEventSinkLayer: Layer.Layer<EventSink> = Layer.succeed(EventSink, {
  emit: () => Effect.void,
})

export function emitEvent(event: ReconcileEvent): Effect.Effect<void> {
  return Effect.serviceOption(EventSink).pipe(
    Effect.flatMap((opt) => (opt._tag === "Some" ? opt.value.emit(event) : Effect.void)),
  )
}

export interface CollectingEventSink {
  readonly layer: Layer.Layer<EventSink>
  readonly events: Effect.Effect<readonly ReconcileEvent[]>
}

/** Build an in-memory `EventSink` that records every emitted `ReconcileEvent` in order. */
export const makeCollectingEventSink: Effect.Effect<CollectingEventSink> = Effect.gen(function* () {
  const ref = yield* Ref.make<readonly ReconcileEvent[]>([])
  const layer = Layer.succeed(EventSink, {
    emit: (event) => Ref.update(ref, (prev) => [...prev, event]),
  })
  return {
    layer,
    events: Ref.get(ref),
  }
})

/** Extract a concise human-readable failure message from an Effect `Cause` or raw error value. */
export function formatFailureMessage(errorOrCause: unknown): string {
  if (Cause.isCause(errorOrCause)) {
    const squashed = Cause.squash(errorOrCause)
    return formatSingleError(squashed)
  }
  return formatSingleError(errorOrCause)
}

function formatSingleError(error: unknown): string {
  if (error instanceof Error) {
    return error.message.length > 0 ? error.message : error.name
  }
  if (typeof error === "object" && error !== null) {
    const rec = error as Record<string, unknown>
    if (typeof rec.message === "string" && rec.message.length > 0) {
      return rec.message
    }
    if (typeof rec._tag === "string") {
      return rec._tag
    }
  }
  if (typeof error === "string") return error
  return String(error)
}
