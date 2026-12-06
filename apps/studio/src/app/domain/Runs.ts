import { Schema } from "effect"

import { humanize } from "./Words.ts"

const Count = Schema.NumberFromString
const Text = Schema.optionalKey(Schema.NullOr(Schema.String))

export const StepKind = Schema.Literals(["perform", "decide", "route", "wait", "succeed", "fail"])
export type StepKind = typeof StepKind.Type

export const StepStatus = Schema.Literals(["pending", "running", "waiting", "done", "failed", "skipped"])
export type StepStatus = typeof StepStatus.Type

export const StepReceipt = Schema.Struct({
  kind: Schema.Literals(["function", "decision", "commit"]),
  receiptHash: Schema.String,
  commitSeq: Count,
  recordedAtMs: Count,
  executor: Text,
  episodeId: Text,
})
export type StepReceipt = typeof StepReceipt.Type

export const RunStep = Schema.Struct({
  id: Schema.String,
  label: Text,
  kind: StepKind,
  status: StepStatus,
  waitingOn: Schema.optionalKey(Schema.NullOr(Schema.Literals(["decision", "executor", "timer"]))),
  startedAtMs: Schema.optionalKey(Schema.NullOr(Count)),
  endedAtMs: Schema.optionalKey(Schema.NullOr(Count)),
  receipts: Schema.Array(StepReceipt),
  error: Schema.optionalKey(Schema.NullOr(Schema.Struct({ code: Schema.String, message: Schema.String }))),
})
export type RunStep = typeof RunStep.Type

export const Run = Schema.Struct({
  id: Schema.String,
  generation: Count,
  flow: Schema.Struct({ ruleId: Schema.String, version: Schema.String, title: Text }),
  objectType: Schema.String,
  state: Text,
  version: Count,
  createdAtMs: Count,
  updatedAtMs: Count,
  terminal: Schema.optionalKey(Schema.Boolean),
  steps: Schema.optionalKey(Schema.Array(RunStep)),
  decision: Schema.optionalKey(Schema.NullOr(Schema.Struct({ id: Schema.String }))),
})
export type Run = typeof Run.Type

export type Phase = "running" | "waiting" | "succeeded" | "failed" | "ended" | "active"

export const RUNS_UNAVAILABLE = "This cell doesn't serve runs yet."

export const stepTitle = (step: Pick<RunStep, "id" | "label">): string => step.label ?? humanize(step.id)
export const flowIdOf = (run: Pick<Run, "flow">): string => run.flow.ruleId.replace(/\.flow\.rule$/, "")
export const runTitle = (run: Pick<Run, "flow">): string => run.flow.title ?? humanize(flowIdOf(run))

const waitsOnPerson = (step: RunStep): boolean => step.status === "waiting" && (step.waitingOn === "decision" || ((step.waitingOn ?? undefined) === undefined && step.kind === "decide"))
const failed = (steps: readonly RunStep[]): boolean => steps.some((step) => step.status === "failed" || (step.kind === "fail" && step.status === "done"))
const succeeded = (steps: readonly RunStep[]): boolean => steps.some((step) => step.kind === "succeed" && step.status === "done")

export const phaseOf = (run: Pick<Run, "steps" | "decision" | "state" | "terminal">): Phase => {
  const steps = run.steps
  const ended = run.terminal === true || (run.state ?? null) === null
  if (steps === undefined) return ended ? "ended" : "active"
  if (ended) return failed(steps) ? "failed" : succeeded(steps) ? "succeeded" : "ended"
  if (steps.some((step) => step.status === "running")) return "running"
  if ((run.decision ?? null) !== null || steps.some(waitsOnPerson)) return "waiting"
  if (steps.some((step) => step.status === "waiting")) return "active"
  if (failed(steps)) return "failed"
  if (succeeded(steps)) return "succeeded"
  if (steps.some((step) => step.status === "pending")) return "running"
  return "ended"
}

export const isLive = (phase: Phase): boolean => phase === "running" || phase === "active" || phase === "waiting"

export const tookWords = (step: RunStep): string | undefined => {
  const started = step.startedAtMs ?? null
  const ended = step.endedAtMs ?? null
  return started === null || ended === null ? undefined : `${Math.max(0, Math.round((ended - started) / 100) / 10)} s`
}
