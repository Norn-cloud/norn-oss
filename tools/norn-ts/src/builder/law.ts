import { Result } from "effect"
/** Law authoring is data over ZEN, lowered to the Rust-owned LawIR contract. */
import { type Json, toJson } from "../canonical.ts"
import { type EnvelopeOptions, envelope } from "./envelope.ts"
import * as X from "./expr.ts"
import type { ValueSchema } from "./schema.ts"
import type { Localized } from "./labels.ts"

export type LawModality = { readonly kind: "always" | "never" | "eventually" } | { readonly kind: "until"; readonly predicate: string }
export type LawTiming = { readonly kind: "within"; readonly millis: string } | { readonly kind: "before_deadline"; readonly property: string }
export type LawResponse =
  | { readonly kind: "predicate"; readonly expression: string }
  | { readonly kind: "invariant"; readonly objectType: string; readonly invariantId: string }
  | { readonly kind: "action"; readonly artifactId: string }
  | { readonly kind: "transition"; readonly objectType: string; readonly property: string; readonly transitionId: string }
export interface LawScope {
  readonly root: { readonly kind: "company" | "app" | "cell" | "entity"; readonly id: string }
  readonly objectTypes: ReadonlyArray<string>
  readonly lifecycleStates?: ReadonlyArray<{ readonly objectType: string; readonly property: string; readonly states: ReadonlyArray<string> }>
  readonly commitments?: ReadonlyArray<string>
}
/** One declared exception. `overrides` is the law's id or another exception of the same tree;
 * when the condition holds and nothing overrides it, the overridden node does not apply. */
export interface LawException {
  readonly id: string
  readonly overrides: string
  readonly condition: string
  readonly rationale: string
  readonly source: { readonly artifactId: string; readonly pointer: string; readonly bytes?: { readonly start: number; readonly end: number } }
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
  readonly condition?: string
  readonly modality: LawModality
  readonly timing?: LawTiming
  readonly response: LawResponse
  /** Omit when empty: an explicit `[]` is refused, so a law without exceptions keeps its bytes. */
  readonly exceptions?: ReadonlyArray<LawException>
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

/** Reuse the existing typed expression builder; Rust remains the admission authority. */
export function zenPredicate(expression: X.Expr, subject: ValueSchema): string {
  return Result.getOrThrowWith(Result.gen(function* () {
    const scope: X.Scope = new Map([["self", { zen: "self", schema: subject }]])
    if (X.typeOf(expression, scope).type !== "boolean") return yield* Result.fail(new X.ExprError("NORN-FLOW-EXPRESSION", "a law predicate must be Boolean"))
    return X.render(expression, scope)
  }), error => error)
}

export function law(meta: Omit<LawDef, "_tag">): LawDef {
  // Refuse function-valued/non-JSON data before any artifact is emitted.
  toJson(meta)
  return { _tag: "Law", ...meta }
}

export function lowerLaw(def: LawDef, options: EnvelopeOptions): { readonly ok: true; readonly artifact: Json } {
  const law: LawIR = def.inferSourcePath ? { ...def.law, provenance: { ...def.law.provenance, sourcePath: options.sourcePath } } : def.law
  return { ok: true, artifact: envelope({ kind: "law", artifactId: def.id, namespace: def.id.split(".")[0]!, name: def.title, version: def.version, dependencies: toJson(def.dependencies) as Json[] }, law, options) }
}

/** Inverse source face. Scope and envelope provenance come from the same options. */
export function printLaw(def: Omit<LawDef, "_tag">): string {
  return `import { Norn } from "@norn/authoring"\nexport const law = Norn.law(${JSON.stringify(toJson(def), null, 2)})\n`
}
