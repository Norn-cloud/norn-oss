import { Schema } from "effect"
import { existsSync, readFileSync } from "./file-system.ts"
import { join } from "node:path"
import type { Json } from "./canonical.ts"
import { FLOW_LIMITS, retryDelay } from "./builder/lower-flow.ts"
import type { FlowDef, Step } from "./builder/flow.ts"
import { TOOL_ROOT } from "./profile.ts"

// A released package carries the limits profile beside the authoring profile;
// a checkout reads the kernel's golden, of which that is a byte-identical copy.
const PACKAGED_LIMITS = join(TOOL_ROOT, "profile", "norn.limits.v1.canonical.json")
export const LIMITS_PROFILE_PATH = existsSync(PACKAGED_LIMITS)
  ? PACKAGED_LIMITS
  : join(TOOL_ROOT, "..", "..", "crates", "norn-ir", "tests", "golden", "norn.limits.v1.canonical.json")

export interface LimitsProfile {
  readonly id: string
  readonly version: number
  readonly envelope: { readonly max_commands: number; readonly max_events: number; readonly max_output_bytes: number; readonly max_timers: number }
}

const decodeLimits = Schema.decodeUnknownSync(Schema.fromJsonString(Schema.StructWithRest(Schema.Struct({
  id: Schema.String,
  version: Schema.Int,
  envelope: Schema.Struct({
    max_commands: Schema.Int,
    max_events: Schema.Int,
    max_output_bytes: Schema.Int,
    max_timers: Schema.Int,
  }),
}), [Schema.Record(Schema.String, Schema.Unknown)])))

export function loadLimitsProfile(path: string = LIMITS_PROFILE_PATH): LimitsProfile {
  return decodeLimits(readFileSync(path, "utf8"))
}

export interface StepLimits {
  readonly step: string
  readonly kind: "perform" | "sleep"
  readonly function?: string
  /** Attempts including the first (`recurs + 1`); 1 without a retry. */
  readonly maxAttempts?: number
  /** The timer before each retry, in order. */
  readonly retryDelaysMillis?: ReadonlyArray<number>
  readonly timerMillis?: number
}

export interface LimitCheck {
  readonly limit: string
  readonly value: number
  readonly max: number
  readonly ok: boolean
}

export interface FlowLimits {
  readonly flow: string
  readonly steps: ReadonlyArray<StepLimits>
  readonly durableSteps: number
  readonly rows: number
  /** Most commands one decision emits. */
  readonly maxFanOut: number
  /** Most timers one decision emits. */
  readonly maxTimersPerDecision: number
  /** Longest single timer. */
  readonly maxTimerMillis: number
  /** The cell's per-decision output cap (`envelope.max_output_bytes`); the payload a decision emits must fit it. */
  readonly maxOutputBytes: number
  readonly checks: ReadonlyArray<LimitCheck>
}

function walk(steps: ReadonlyArray<Step>, out: StepLimits[]): void {
  for (const step of steps) {
    switch (step._tag) {
      case "Perform":
        out.push({ step: step.step, kind: "perform", function: `${step.fn.id}@${step.fn.version}`, maxAttempts: 1, retryDelaysMillis: [] })
        break
      case "Retry": {
        const recurs = step.policy.recurs ?? 0
        const delays = Array.from({ length: recurs }, (_, i) => retryDelay(step.policy, i + 1))
        out.push({ step: step.perform.step, kind: "perform", function: `${step.perform.fn.id}@${step.perform.fn.version}`, maxAttempts: recurs + 1, retryDelaysMillis: delays })
        break
      }
      case "Sleep":
        out.push({ step: step.step, kind: "sleep", timerMillis: step.millis })
        break
      case "Route":
        for (const branch of step.branches) walk(branch.then, out)
        walk(step.otherwise, out)
        break
      case "CatchTag":
        walk(step.body, out)
        walk(step.handler, out)
        break
      case "Compose":
        walk(step.body, out)
        break
      case "All":
        walk(step.steps, out)
        break
      default:
        break
    }
  }
}

/**
 * The number of top-level elements emitted by a typed `CoreProgram` decision cell
 * (`o_commands` / `o_timers`).
 */
export function listLength(cell: unknown): number {
  if (typeof cell !== "object" || cell === null || Array.isArray(cell)) return 0
  const body = (cell as { body?: { lets?: Array<{ id?: number; op?: { kind?: string; items?: unknown[] } }>; result?: number } }).body
  if (!body || !Array.isArray(body.lets) || typeof body.result !== "number") return 0
  const resultLet = body.lets.find((entry) => entry.id === body.result)
  if (!resultLet?.op || resultLet.op.kind !== "list" || !Array.isArray(resultLet.op.items)) return 0
  return resultLet.op.items.length
}

/** The rows of a lowered flow's decide rule (its first decision table). */
function rows(rule: Json | undefined): ReadonlyArray<Record<string, unknown>> {
  const graph = (rule as { payload?: { graph?: { nodes?: Array<{ type?: string; content?: { rules?: Array<Record<string, unknown>> } }> } } } | undefined)?.payload?.graph
  return graph?.nodes?.find((n) => n.type === "decisionTableNode")?.content?.rules ?? []
}

export function flowLimits(def: FlowDef, artifacts: ReadonlyArray<Json>, profile: LimitsProfile = loadLimitsProfile()): FlowLimits {
  const steps: StepLimits[] = []
  walk(def.body, steps)
  const rule = artifacts.find((a) => (a as { kind?: string }).kind === "rule")
  // The final wildcard row (absent `c_when`) is not a generated row; FLOW_LIMITS.maxRows excludes it too.
  const table = rows(rule).filter((r) => Object.hasOwn(r, "c_when") && r.c_when !== undefined)
  const maxFanOut = Math.max(0, ...table.map((r) => listLength(r.o_commands)))
  const maxTimersPerDecision = Math.max(0, ...table.map((r) => listLength(r.o_timers)))
  const timers = steps.flatMap((s) => [...(s.retryDelaysMillis ?? []), ...(s.timerMillis === undefined ? [] : [s.timerMillis])])
  const maxTimerMillis = Math.max(0, ...timers)
  const maxRecurs = Math.max(0, ...steps.map((s) => (s.maxAttempts ?? 1) - 1))
  const check = (limit: string, value: number, max: number): LimitCheck => ({ limit, value, max, ok: value <= max })
  return {
    flow: `${def.meta.id}@${def.meta.version}`,
    steps,
    durableSteps: steps.length,
    rows: table.length,
    maxFanOut,
    maxTimersPerDecision,
    maxTimerMillis,
    maxOutputBytes: profile.envelope.max_output_bytes,
    checks: [
      check("flow.maxRecurs", maxRecurs, FLOW_LIMITS.maxRecurs),
      check("flow.maxTimerMillis", maxTimerMillis, FLOW_LIMITS.maxTimerMillis),
      check("flow.maxSteps", steps.length, FLOW_LIMITS.maxSteps),
      check("flow.maxRows", table.length, FLOW_LIMITS.maxRows),
      check(`${profile.id}/${profile.version}.envelope.max_commands`, maxFanOut, profile.envelope.max_commands),
      check(`${profile.id}/${profile.version}.envelope.max_timers`, maxTimersPerDecision, profile.envelope.max_timers),
    ],
  }
}

export function renderFlowLimits(limits: ReadonlyArray<FlowLimits>): string {
  const lines: string[] = []
  for (const f of limits) {
    lines.push(`flow ${f.flow}: ${f.durableSteps} durable steps, ${f.rows} rows, fan-out ${f.maxFanOut}, ${f.maxTimersPerDecision} timer(s)/decision, longest timer ${f.maxTimerMillis} ms, output cap ${f.maxOutputBytes} B/decision`)
    for (const s of f.steps) {
      lines.push(
        s.kind === "perform"
          ? `  perform ${s.step} -> ${s.function}: max ${s.maxAttempts} attempt(s)${(s.retryDelaysMillis ?? []).length > 0 ? `, retry timers ${(s.retryDelaysMillis ?? []).join("/")} ms` : ""}`
          : `  sleep ${s.step}: ${s.timerMillis} ms`,
      )
    }
    for (const c of f.checks.filter((x) => !x.ok)) lines.push(`  OVER LIMIT ${c.limit}: ${c.value} > ${c.max}`)
  }
  return lines.join("\n")
}
