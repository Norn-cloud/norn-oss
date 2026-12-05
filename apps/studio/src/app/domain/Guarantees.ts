import { Schema } from "effect"

export const Verdict = Schema.Union([
  Schema.Struct({ kind: Schema.Literal("bounded-pass") }),
  Schema.Struct({ kind: Schema.Literal("refuted") }),
  Schema.Struct({ kind: Schema.Literal("unknown"), reason: Schema.String }),
])
export type Verdict = typeof Verdict.Type

export const Level = Schema.Struct({ kind: Schema.Literals(["exhaustive-finite/bounded", "runtime-enforced", "parity-tested", "unknown"]) })

export const Scalar = Schema.Struct({
  coefficient: Schema.String,
  scale: Schema.Number,
  unit: Schema.NullOr(Schema.Struct({ system: Schema.String, code: Schema.String })),
})

export const Scenario = Schema.Struct({
  kind: Schema.Literals(["counterexample", "non-vacuity-witness"]),
  writerArtifactId: Schema.String,
  identity: Schema.String,
  states: Schema.Array(Schema.Struct({ exists: Schema.Boolean, values: Schema.Record(Schema.String, Scalar) })),
})
export type Scenario = typeof Scenario.Type

export const Goal = Schema.Struct({
  index: Schema.Number,
  goalKind: Schema.String,
  verdict: Verdict,
  level: Level,
  scenario: Schema.optionalKey(Schema.NullOr(Scenario)),
})
export type Goal = typeof Goal.Type

export const GuaranteesDocument = Schema.Struct({
  lawId: Schema.String,
  lawVersion: Schema.String,
  verdict: Verdict,
  level: Level,
  boundsJson: Schema.String,
  goals: Schema.Array(Goal),
  total: Schema.Number,
  eligible: Schema.Number,
  discharged: Schema.Number,
})
export type GuaranteesDocument = typeof GuaranteesDocument.Type

export const RecordedGuarantees = Schema.Struct({ declared: GuaranteesDocument, broken: GuaranteesDocument })
export type RecordedGuarantees = typeof RecordedGuarantees.Type

const BoundsProfile = Schema.Struct({ declaredBoundsProfile: Schema.optionalKey(Schema.Struct({ enabledCases: Schema.optionalKey(Schema.Number) })) })

export const casesOf = (boundsJson: string): number | undefined => {
  const decoded = Schema.decodeUnknownOption(Schema.fromJsonString(BoundsProfile))(boundsJson)
  return decoded._tag === "Some" ? decoded.value.declaredBoundsProfile?.enabledCases : undefined
}

export const verdictWords = (verdict: Verdict): string =>
  verdict.kind === "bounded-pass" ? "Holds in every checked case" : verdict.kind === "refuted" ? "Refuted" : "Unknown"

export const scalarWords = ({ coefficient, scale, unit }: typeof Scalar.Type): string => {
  const negative = coefficient.startsWith("-")
  const digits = (negative ? coefficient.slice(1) : coefficient).padStart(scale + 1, "0")
  const whole = scale > 0 ? `${digits.slice(0, digits.length - scale)}.${digits.slice(digits.length - scale)}` : digits
  return `${negative ? "-" : ""}${whole}${unit === null ? "" : ` ${unit.code}`}`
}

export const fieldWords = (name: string): string => name.replaceAll("_", " ")
