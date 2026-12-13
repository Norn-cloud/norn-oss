import { Data, Effect } from "effect"
import * as S from "./schema.ts"
import { fn, taggedError, type FnRef } from "./flow.ts"

const at = { file: "tools/norn-ts/src/builder/builtins.ts", line: 1 }

export class BuiltinSpecError extends Data.TaggedError("BuiltinSpecError")<{ readonly message: string }> {}
const refuse = (message: string): Effect.Effect<never, BuiltinSpecError> => Effect.fail(new BuiltinSpecError({ message }))

const closedFields = <F extends string>(
  fields: ReadonlyArray<F>,
  table: ReadonlyMap<F, S.ValueSchema>,
  empty: string,
  unknown: string,
): Effect.Effect<S.ObjectSchema, BuiltinSpecError> => {
  if (fields.length === 0) return refuse(empty)
  const properties: Record<string, S.ValueSchema> = {}
  for (const field of fields) {
    const schema = table.get(field)
    if (schema === undefined) return refuse(`${unknown}: ${String(field)}`)
    properties[field] = schema
  }
  return Effect.succeed(S.record(properties))
}

/** One decision option: `id` is `[a-z][a-z0-9_]*`; its effect names exactly one of an action or a binding. */
const OPTION = S.record({
  id: S.text(),
  label: S.text(),
  effect: S.record({ action: S.text(), binding: S.text() }, ["action", "binding"]),
  scope: S.text(),
})

export const DECISION_FN: FnRef = fn({
  id: "norn.decision",
  version: "1",
  input: S.record(
    {
      question: S.text(),
      risk: S.text(["low", "medium", "high"]),
      options: S.array(OPTION),
      agentPick: S.text(),
      decider: S.record({ roles: S.array(S.text()), law: S.text() }, ["law"]),
      expiresInMs: S.integer,
    },
    ["agentPick", "expiresInMs"],
  ),
  output: S.record({ choice: S.text(), note: S.text() }, ["note"]),
  errors: [taggedError("Expired", S.record({}), { at }), taggedError("Withdrawn", S.record({}), { at })],
  at,
})

/** Optional provenance trace context forwarded by `norn.action@1` steps. */
const TRACE_CONTEXT = S.record(
  {
    traceId: S.text(),
    intentRef: S.text(),
    sessionDigest: S.text(),
  },
  ["intentRef", "sessionDigest"],
)

export type ActionStepPinField = "artifactId" | "version" | "digest" | "definitionsVersion"

const ACTION_STEP_PIN_FIELDS: ReadonlyMap<ActionStepPinField, S.ValueSchema> = new Map<
  ActionStepPinField,
  S.ValueSchema
>([
  ["artifactId", S.text()],
  ["version", S.text()],
  ["digest", S.text()],
  ["definitionsVersion", S.integer],
])

const actionStepPinSchema = (fields: ReadonlyArray<ActionStepPinField>): Effect.Effect<S.ObjectSchema, BuiltinSpecError> =>
  closedFields(fields, ACTION_STEP_PIN_FIELDS, "actionFn pinFields must declare at least one pin field (empty pin `{}` is rejected by norn.action@1)", "unknown actionFn pin field")

export const checkActionFn = (
  action: string,
  input: S.ObjectSchema,
  options?: { readonly pinFields?: readonly [ActionStepPinField, ...ActionStepPinField[]] },
): Effect.Effect<FnRef, BuiltinSpecError> => Effect.gen(function* () {
  const stepInput = options?.pinFields !== undefined
    ? S.record(
        { action: S.text([action]), input, trace: TRACE_CONTEXT, pin: yield* actionStepPinSchema(options.pinFields) },
        ["trace", "pin"],
      )
    : S.record({ action: S.text([action]), input, trace: TRACE_CONTEXT }, ["trace"])
  return fn({
    id: "norn.action",
    version: "1",
    input: stepInput,
    output: S.record({ objectType: S.text(), objectId: S.text(), version: S.integer }),
    errors: [taggedError("Denied", S.record({}), { at }), taggedError("Refused", S.record({ code: S.text() }, ["code"]), { at })],
    at,
  })
})

export function actionFn(
  action: string,
  input: S.ObjectSchema,
  options?: { readonly pinFields?: readonly [ActionStepPinField, ...ActionStepPinField[]] },
): FnRef {
  return Effect.runSync(checkActionFn(action, input, options))
}

export type QuestionStepPinField = ActionStepPinField

export type QuestionFreshnessField = "maxAgeMs" | "requireExact"

const QUESTION_FRESHNESS_FIELDS: ReadonlyMap<QuestionFreshnessField, S.ValueSchema> = new Map<
  QuestionFreshnessField,
  S.ValueSchema
>([
  ["maxAgeMs", S.integer],
  ["requireExact", S.boolean],
])

const questionStepPinSchema = (fields: ReadonlyArray<QuestionStepPinField>): Effect.Effect<S.ObjectSchema, BuiltinSpecError> =>
  closedFields(fields, ACTION_STEP_PIN_FIELDS, "questionFn pinFields must declare at least one pin field (empty pin `{}` is rejected by norn.question@1)", "unknown questionFn pin field")

const questionFreshnessSchema = (fields: ReadonlyArray<QuestionFreshnessField>): Effect.Effect<S.ObjectSchema, BuiltinSpecError> =>
  closedFields(fields, QUESTION_FRESHNESS_FIELDS, "questionFn freshnessFields must declare at least one freshness field (empty freshness `{}` is rejected by norn.question@1)", "unknown questionFn freshness field")

const QUESTION_REVISION_SCHEMA = S.record({
  seq: S.integer,
  hash: S.text(),
  commits: S.integer,
})

const QUESTION_ROW_SCHEMA = S.record({
  bucketKey: S.text(),
  value: S.nullable(S.text()),
  totals: S.array(S.text()),
  memberCount: S.integer,
  suppressed: S.boolean,
})

/** Closed `Answered` output schema matching `crates/norn-builtins/src/schemas/question.output.json`. */
const QUESTION_OUTPUT_SCHEMA = S.record({
  status: S.text(["Answered"]),
  question: S.text(),
  grain: S.text(),
  engine: S.text(["cell", "ivm", "duckdb", "datafusion"]),
  freshness: S.text(["exact", "fresh"]),
  complete: S.boolean,
  queryPin: S.text(),
  definitionPin: S.text(),
  authorityPin: S.text(),
  readToken: S.text(),
  revision: QUESTION_REVISION_SCHEMA,
  effectiveAsOf: S.text(),
  knownAsOf: S.integer,
  nowMs: S.integer,
  rowCount: S.integer,
  value: S.nullable(S.text()),
  rows: S.array(QUESTION_ROW_SCHEMA),
})

/** Options for constructing a typed `norn.question@1` handle. */
export interface QuestionFnOptions {
  /** Closed schema for optional parameter bindings (`params`). */
  readonly params?: S.ObjectSchema
  /** Whether the step may pass an `asOf` RFC 3339 cutoff string. */
  readonly asOf?: boolean
  /** Freshness guard fields required when `freshness` is supplied (rejects empty `{}`). */
  readonly freshnessFields?: readonly [QuestionFreshnessField, ...QuestionFreshnessField[]]
  readonly pinFields?: readonly [QuestionStepPinField, ...QuestionStepPinField[]]
}

function isQuestionParamScalar(schema: S.ValueSchema): boolean {
  const isScalarType = (t: string): boolean =>
    t === "string" || t === "integer" || t === "number" || t === "boolean" || t === "null"
  if (typeof schema.type === "string") return isScalarType(schema.type)
  return schema.type.length > 0 && schema.type.every(isScalarType)
}

function validateQuestionParamsSchema(params: S.ObjectSchema): Effect.Effect<S.ObjectSchema, BuiltinSpecError> {
  if (params.type !== "object") {
    return refuse("questionFn params schema must have type object")
  }
  const extra = params.additionalProperties as unknown
  if (extra !== false) {
    if (typeof extra !== "object" || extra === null || !isQuestionParamScalar(extra as S.ValueSchema)) {
      return refuse("questionFn params schema must set additionalProperties to false or a scalar schema")
    }
  }
  if (params.properties !== undefined) {
    for (const [name, field] of Object.entries(params.properties)) {
      if (!isQuestionParamScalar(field)) {
        return refuse(`questionFn params field ${JSON.stringify(name)} must have a scalar schema`)
      }
    }
  }
  return Effect.succeed(params)
}

export const checkQuestionFn = (question: string, options?: QuestionFnOptions): Effect.Effect<FnRef, BuiltinSpecError> => Effect.gen(function* () {
  const properties: Record<string, S.ValueSchema> = {
    question: S.text([question]),
  }
  const optional: string[] = []
  if (options?.params !== undefined) {
    properties.params = yield* validateQuestionParamsSchema(options.params)
    optional.push("params")
  }
  if (options?.asOf === true) {
    properties.asOf = S.text()
    optional.push("asOf")
  }
  if (options?.freshnessFields !== undefined) {
    properties.freshness = yield* questionFreshnessSchema(options.freshnessFields)
    optional.push("freshness")
  }
  properties.trace = TRACE_CONTEXT
  optional.push("trace")
  if (options?.pinFields !== undefined) {
    properties.pin = yield* questionStepPinSchema(options.pinFields)
    optional.push("pin")
  }
  return fn({
    id: "norn.question",
    version: "1",
    input: S.record(properties, optional),
    output: QUESTION_OUTPUT_SCHEMA,
    errors: [
      taggedError(
        "StaleSource",
        S.record(
          {
            code: S.text(),
            freshness: S.text(["stale", "incomplete", "fresh"]),
            complete: S.boolean,
            sources: S.array(S.text()),
          },
          ["code", "freshness", "complete", "sources"],
        ),
        { at },
      ),
      taggedError("Denied", S.record({}), { at }),
      taggedError("Refused", S.record({ code: S.text() }, ["code"]), { at }),
    ],
    at,
  })
})

export function questionFn(question: string, options?: QuestionFnOptions): FnRef {
  return Effect.runSync(checkQuestionFn(question, options))
}
