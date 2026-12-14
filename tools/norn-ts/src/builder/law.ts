/** Law authoring lowers typed predicates directly to the Rust-owned LawIR CoreProgram contract. */
import { Data, Effect } from "effect"
import { type Json, toJson } from "../canonical.ts"
import type { CoreProgram } from "../v2/core-wire.ts"
import { type EnvelopeOptions, envelope } from "./envelope.ts"
import type { Localized } from "./labels.ts"

export type LawModality = { readonly kind: "always" | "never" | "eventually" } | { readonly kind: "until"; readonly predicate: CoreProgram }
export type LawTiming = { readonly kind: "within"; readonly millis: string } | { readonly kind: "before_deadline"; readonly property: string }
export type LawResponse =
  | { readonly kind: "predicate"; readonly expression: CoreProgram }
  | { readonly kind: "invariant"; readonly objectType: string; readonly invariantId: string }
  | { readonly kind: "action"; readonly artifactId: string }
  | { readonly kind: "transition"; readonly objectType: string; readonly property: string; readonly transitionId: string }
export interface LawScope {
  readonly root: { readonly kind: "company" | "app" | "cell" | "entity" | "pack"; readonly id: string }
  readonly objectTypes: ReadonlyArray<string>
  readonly lifecycleStates?: ReadonlyArray<{ readonly objectType: string; readonly property: string; readonly states: ReadonlyArray<string> }>
  readonly commitments?: ReadonlyArray<string>
}
/** One declared exception. `overrides` is the law's id or another exception of the same tree;
 * when the condition holds and nothing overrides it, the overridden node does not apply. */
export interface LawException {
  readonly id: string
  readonly overrides: string
  readonly condition: CoreProgram
  readonly rationale: string
  readonly source: { readonly artifactId: string; readonly pointer: string; readonly bytes?: { readonly start: number; readonly end: number } }
}
export interface LawSettingBinding {
  readonly alias: string
  readonly settingKey: string
  readonly valueType: "text" | "number" | "boolean" | "json"
  readonly effectiveAt: { readonly kind: "property"; readonly property: string }
  readonly precedence: ReadonlyArray<Readonly<Record<string, string>>>
}
export interface LawIR {
  readonly lawVersion: "0.1"
  readonly id: string
  readonly owner: string
  readonly severity: "error" | "warning"
  readonly rationale: string
  readonly provenance: { readonly source: "authoring_sdk" | "agent" | "migration" | "import" | "system"; readonly sourcePath?: string; readonly actorId?: string; readonly createdAt?: string }
  readonly scope: LawScope
  readonly subject: string
  readonly condition?: CoreProgram
  readonly modality: LawModality
  readonly timing?: LawTiming
  readonly response: LawResponse
  /** Omit when empty: an explicit `[]` is refused, so a law without exceptions keeps its bytes. */
  readonly exceptions?: ReadonlyArray<LawException>
  readonly settings?: ReadonlyArray<LawSettingBinding>
}
export interface LawDef extends Localized {
  readonly _tag: "Law"
  readonly id: string
  readonly title: string
  readonly version: string
  readonly law: LawIR
  readonly dependencies: ReadonlyArray<{ readonly artifactId: string; readonly kind: "entity" | "action" | "rule" | "policy" | "law" | "connector" | "mapping" | "relation" | "derived" | "setting"; readonly version: string; readonly required: boolean }>
  /** `law(name, spec)` (A3): `provenance.sourcePath` is the compiled module's path. */
  readonly inferSourcePath?: true
}

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value)

export class LawShapeError extends Data.TaggedError("LawShapeError")<{ readonly message: string }> {}
const shape = (message: string): Effect.Effect<never, LawShapeError> => Effect.fail(new LawShapeError({ message }))

const rejectUnknownMembers = (obj: Record<string, unknown>, allowed: ReadonlyArray<string>, owner: string): Effect.Effect<void, LawShapeError> => {
  const unknown = Object.keys(obj).find((key) => !allowed.includes(key))
  return unknown === undefined ? Effect.void : shape(`${owner} has unknown member ${JSON.stringify(unknown)}`)
}

const checkLawCoreBlock = (body: unknown, slot: string, checkBoolResult: boolean, depth: number): Effect.Effect<void, LawShapeError> => Effect.gen(function* () {
  if (depth > 64) return yield* shape(`${slot} CoreProgram block nesting exceeds 64`)
  if (!isRecord(body)) return yield* shape(`${slot} CoreProgram must have a body block`)
  yield* rejectUnknownMembers(body, ["lets", "result"], `${slot} CoreProgram body`)
  if (!Array.isArray(body.lets) || typeof body.result !== "number" || !Number.isInteger(body.result)) {
    return yield* shape(`${slot} CoreProgram body must contain lets and an integer result id`)
  }
  for (const entry of body.lets) {
    if (!isRecord(entry)) return yield* shape(`${slot} CoreProgram let must be an object`)
    const { ty, op } = entry
    if (typeof entry.id !== "number" || !Number.isInteger(entry.id) || !isRecord(ty) || typeof ty.kind !== "string" || !isRecord(op) || typeof op.kind !== "string") {
      return yield* shape(`${slot} CoreProgram let must contain integer id, ty and op`)
    }
    if (op.kind === "param" || op.kind === "declassify" || op.kind === "endorse") {
      return yield* shape(`${slot} CoreProgram forbids ${op.kind} ops`)
    }
    if (op.kind === "read" || op.kind === "exists") {
      const path = op.path
      if (
        !isRecord(path) ||
        path.alias !== "self" ||
        typeof path.property !== "string" ||
        (path.hops !== undefined && (!Array.isArray(path.hops) || !path.hops.every((h) => typeof h === "string")))
      ) {
        return yield* shape(`${slot} CoreProgram reads only self paths`)
      }
    } else if (op.kind === "if") {
      yield* checkLawCoreBlock(op.then, slot, false, depth + 1)
      yield* checkLawCoreBlock(op.otherwise, slot, false, depth + 1)
    } else if (op.kind === "fold") {
      yield* checkLawCoreBlock(op.step, slot, false, depth + 1)
    }
  }
  if (checkBoolResult) {
    const resultLet = body.lets.find((entry) => isRecord(entry) && entry.id === body.result) as { ty?: { kind?: unknown } } | undefined
    if (!resultLet || resultLet.ty?.kind !== "bool") {
      return yield* shape(`${slot} CoreProgram must return boolean`)
    }
  }
})

export const checkLawCoreProgram = (value: unknown, slot: string): Effect.Effect<CoreProgram, LawShapeError> => Effect.gen(function* () {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return yield* shape(`${slot} must be a typed CoreProgram object`)
  }
  const obj = value as Record<string, unknown>
  yield* rejectUnknownMembers(obj, ["params", "tables", "body"], `${slot} CoreProgram`)
  if (!Array.isArray(obj.params) || obj.params.length !== 0) {
    return yield* shape(`${slot} CoreProgram must have empty params`)
  }
  if (obj.tables !== undefined) {
    if (!Array.isArray(obj.tables)) {
      return yield* shape(`${slot} CoreProgram tables must be an array`)
    }
    for (const table of obj.tables) {
      if (!isRecord(table)) return yield* shape(`${slot} CoreProgram table must be an object`)
      if (!Array.isArray(table.arms)) return yield* shape(`${slot} CoreProgram table must have arms`)
      for (const arm of table.arms) {
        if (!isRecord(arm)) return yield* shape(`${slot} CoreProgram table arm must be an object`)
        if (arm.guard !== undefined) yield* checkLawCoreBlock(arm.guard, slot, false, 1)
        yield* checkLawCoreBlock(arm.body, slot, false, 1)
      }
    }
  }
  yield* checkLawCoreBlock(obj.body, slot, true, 0)
  return value as CoreProgram
})
export function assertLawCoreProgram(value: unknown, slot: string): CoreProgram {
  return Effect.runSync(checkLawCoreProgram(value, slot))
}

export const checkLawModality = (value: unknown, slot = "law.modality"): Effect.Effect<LawModality, LawShapeError> => Effect.gen(function* () {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return yield* shape(`${slot} must be a LawModality object`)
  }
  const obj = value as Record<string, unknown>
  if (obj.kind === "until") {
    yield* rejectUnknownMembers(obj, ["kind", "predicate"], slot)
    yield* checkLawCoreProgram(obj.predicate, `${slot}.predicate`)
    return value as LawModality
  }
  if (obj.kind === "always" || obj.kind === "never" || obj.kind === "eventually") {
    yield* rejectUnknownMembers(obj, ["kind"], slot)
    return value as LawModality
  }
  return yield* shape(`${slot} has unsupported modality kind`)
})
export function assertLawModality(value: unknown, slot = "law.modality"): LawModality {
  return Effect.runSync(checkLawModality(value, slot))
}

export const lawEffect = (meta: Omit<LawDef, "_tag">): Effect.Effect<LawDef, LawShapeError> => Effect.gen(function* () {
  toJson(meta)
  if (meta.law.condition !== undefined) yield* checkLawCoreProgram(meta.law.condition, "law.condition")
  yield* checkLawModality(meta.law.modality, "law.modality")
  if (meta.law.response.kind === "predicate") yield* checkLawCoreProgram(meta.law.response.expression, "law.response.expression")
  if (meta.law.exceptions !== undefined) {
    for (const [idx, ex] of meta.law.exceptions.entries()) {
      yield* checkLawCoreProgram(ex.condition, `law.exceptions[${idx}].condition`)
    }
  }
  return { _tag: "Law", ...meta } as const
})
export function law(meta: Omit<LawDef, "_tag">): LawDef {
  return Effect.runSync(lawEffect(meta))
}

export function lowerLaw(def: LawDef, options: EnvelopeOptions): { readonly ok: true; readonly artifact: Json } {
  const law: LawIR = def.inferSourcePath ? { ...def.law, provenance: { ...def.law.provenance, sourcePath: options.sourcePath } } : def.law
  return { ok: true, artifact: envelope({ kind: "law", artifactId: def.id, namespace: def.id.split(".")[0]!, name: def.title, version: def.version, dependencies: toJson(def.dependencies) as Json[] }, law, options) }
}

/** Inverse source face. Scope and envelope provenance come from the same options. */
export function printLaw(def: Omit<LawDef, "_tag">): string {
  return `import { Norn } from "@norn/authoring"\nexport const law = Norn.law(${JSON.stringify(toJson(def), null, 2)})\n`
}
