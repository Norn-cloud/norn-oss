import { Result } from "effect"
import { ValidationError } from "../validation.ts"
import * as S from "./schema.ts"
import { fn, taggedError, type FnRef } from "./flow.ts"

const at = { file: "tools/norn-ts/src/builder/builtins.ts", line: 1 }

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

function actionStepPinSchema(fields: ReadonlyArray<ActionStepPinField>): S.ObjectSchema {
  return Result.getOrThrowWith(Result.gen(function* () {
    if (fields.length === 0) {
      return yield* Result.fail(new ValidationError("actionFn pinFields must declare at least one pin field (empty pin `{}` is rejected by norn.action@1)"))
    }
    const properties: Record<string, S.ValueSchema> = {}
    for (const field of fields) {
      const schema = ACTION_STEP_PIN_FIELDS.get(field)
      if (schema === undefined) {
        return yield* Result.fail(new ValidationError(`unknown actionFn pin field: ${String(field)}`))
      }
      properties[field] = schema
    }
    return S.record(properties)
  }), error => error)
}

export function actionFn(
  action: string,
  input: S.ObjectSchema,
  options?: { readonly pinFields?: readonly [ActionStepPinField, ...ActionStepPinField[]] },
): FnRef {
  const stepInput = options?.pinFields !== undefined
    ? S.record(
        { action: S.text([action]), input, trace: TRACE_CONTEXT, pin: actionStepPinSchema(options.pinFields) },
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

function questionStepPinSchema(fields: ReadonlyArray<QuestionStepPinField>): S.ObjectSchema {
  return Result.getOrThrowWith(Result.gen(function* () {
    if (fields.length === 0) {
      return yield* Result.fail(new ValidationError("questionFn pinFields must declare at least one pin field (empty pin `{}` is rejected by norn.question@1)"))
    }
    const properties: Record<string, S.ValueSchema> = {}
    for (const field of fields) {
      const schema = ACTION_STEP_PIN_FIELDS.get(field)
      if (schema === undefined) {
        return yield* Result.fail(new ValidationError(`unknown questionFn pin field: ${String(field)}`))
      }
      properties[field] = schema
    }
    return S.record(properties)
  }), error => error)
}

function questionFreshnessSchema(fields: ReadonlyArray<QuestionFreshnessField>): S.ObjectSchema {
  return Result.getOrThrowWith(Result.gen(function* () {
    if (fields.length === 0) {
      return yield* Result.fail(new ValidationError("questionFn freshnessFields must declare at least one freshness field (empty freshness `{}` is rejected by norn.question@1)"))
    }
    const properties: Record<string, S.ValueSchema> = {}
    for (const field of fields) {
      const schema = QUESTION_FRESHNESS_FIELDS.get(field)
      if (schema === undefined) {
        return yield* Result.fail(new ValidationError(`unknown questionFn freshness field: ${String(field)}`))
      }
      properties[field] = schema
    }
    return S.record(properties)
  }), error => error)
}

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

function validateQuestionParamsSchema(params: S.ObjectSchema): S.ObjectSchema {
  return Result.getOrThrowWith(Result.gen(function* () {
    if (params.type !== "object") {
      return yield* Result.fail(new ValidationError("questionFn params schema must have type object"))
    }
    const extra = params.additionalProperties as unknown
    if (extra !== false) {
      if (typeof extra !== "object" || extra === null || !isQuestionParamScalar(extra as S.ValueSchema)) {
        return yield* Result.fail(new ValidationError("questionFn params schema must set additionalProperties to false or a scalar schema"))
      }
    }
    if (params.properties !== undefined) {
      for (const [name, field] of Object.entries(params.properties)) {
        if (!isQuestionParamScalar(field)) {
          return yield* Result.fail(new ValidationError(`questionFn params field ${JSON.stringify(name)} must have a scalar schema`))
        }
      }
    }
    return params
  }), error => error)
}

export function questionFn(question: string, options?: QuestionFnOptions): FnRef {
  const properties: Record<string, S.ValueSchema> = {
    question: S.text([question]),
  }
  const optional: string[] = []
  if (options?.params !== undefined) {
    properties.params = validateQuestionParamsSchema(options.params)
    optional.push("params")
  }
  if (options?.asOf === true) {
    properties.asOf = S.text()
    optional.push("asOf")
  }
  if (options?.freshnessFields !== undefined) {
    properties.freshness = questionFreshnessSchema(options.freshnessFields)
    optional.push("freshness")
  }
  properties.trace = TRACE_CONTEXT
  optional.push("trace")
  if (options?.pinFields !== undefined) {
    properties.pin = questionStepPinSchema(options.pinFields)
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
}
