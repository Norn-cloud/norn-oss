import { Arbitrary, Data, Effect, Schema } from "effect"
import { deepStrictEqual } from "node:assert/strict"
import { inspect } from "node:util"
import { environment } from "../src/environment.ts"

export { Arbitrary, Effect, Schema }

const env = environment("NORN_TEST_PROFILE", "NORN_TS_PROPERTY_CASES")
const resolveOptions = (options?: Options): Options | undefined => {
  const override = Number.parseInt(env.NORN_TS_PROPERTY_CASES ?? "", 10)
  const profile = env.NORN_TEST_PROFILE?.trim().toLowerCase()
  const authored = options?.runs ?? 100
  const runs = Number.isFinite(override) && override > 0 ? override
    : profile === "pr" ? (authored <= 8 ? authored : Math.max(12, Math.min(25, Math.floor(authored / 4))))
    : profile === "staging" ? Math.max(authored, Math.min(200, authored * 2))
    : profile === "nightly" || profile === "release" ? Math.max(authored, Math.min(500, authored * 4))
    : options?.runs
  return runs === undefined ? options : { ...options, runs }
}

export class LawBroken extends Data.TaggedError("LawBroken")<{ readonly law: string; readonly detail: string }> {}
class Counterexample extends Data.TaggedError("Counterexample")<{ readonly cause: unknown }> {}

export type Inputs<A> = Arbitrary.Arbitrary<A> | ReadonlyArray<A>
export type Options = Arbitrary.CheckOptions

const show = (value: unknown) => inspect(value, { depth: 6, breakLength: 160, maxStringLength: 2000 })
const detail = <E>(error: E) => show(error instanceof Counterexample ? error.cause : error)
const attempt = <A, E, R>(check: (value: A) => Effect.Effect<unknown, E, R>, value: A) =>
  Effect.suspend(() => check(value)).pipe(Effect.catchDefect(cause => Effect.fail(new Counterexample({ cause }))), Effect.as(true))

const run = <A, E, R>(law: string, inputs: Inputs<A>, check: (value: A) => Effect.Effect<unknown, E, R>, options?: Options) => {
  if (Arbitrary.isArbitrary(inputs)) {
    return Arbitrary.checkEffect(inputs as Arbitrary.Arbitrary<A>, value => attempt(check, value), resolveOptions(options)).pipe(
      Effect.flatMap(result => {
        if (result._tag === "Passed") return Effect.void
        const reason = result._tag !== "Falsified" ? show(result)
          : `${show(result.shrunkInput)}\n${result.failure._tag === "PropertyError" ? detail(result.failure.error) : "returned false"}\nreplay ${result.replay}`
        return Effect.fail(new LawBroken({ law, detail: reason }))
      }),
    )
  }
  const corpus = inputs as ReadonlyArray<A>
  if (corpus.length === 0) return Effect.fail(new LawBroken({ law, detail: "empty corpus" }))
  return Effect.forEach(corpus, (value, index) => attempt(check, value).pipe(
    Effect.mapError(error => new LawBroken({ law, detail: `input ${index} ${show(value)}\n${detail(error)}` })),
  ), { discard: true })
}

export const checkProperty = <A, E, R>(law: string, inputs: Inputs<A>, property: (value: A) => Effect.Effect<unknown, E, R>, options?: Options) =>
  run(law, inputs, property, options)
export const checkOracle = <A, M, E1, R1, E2, R2>(law: string, inputs: Inputs<A>, sides: {
  readonly oracle: (value: A) => Effect.Effect<M, E1, R1>; readonly subject: (value: A) => Effect.Effect<M, E2, R2>
}, options?: Options) =>
  run(law, inputs, value => Effect.all([sides.oracle(value), sides.subject(value)]).pipe(
    Effect.flatMap(([expected, actual]) => Effect.sync(() => deepStrictEqual(actual, expected))),
  ), options)
export const checkContract = <A, O, E1, R1, E2, R2>(law: string, inputs: Inputs<A>, compile: (value: A) => Effect.Effect<O, E1, R1>,
  contract: (value: A, output: O) => Effect.Effect<unknown, E2, R2>, options?: Options) =>
  run(law, inputs, value => compile(value).pipe(Effect.flatMap(output => contract(value, output))), options)

export const literals = <const L extends ReadonlyArray<string | number | boolean>>(values: L) => Arbitrary.schema(Schema.Literals(values))
export const between = (minimum: number, maximum: number) => Arbitrary.schema(Schema.Int.check(Schema.isBetween({ minimum, maximum })))
export const matching = (pattern: RegExp) => Arbitrary.schema(Schema.String.check(Schema.isPattern(pattern)))
export const shuffled = <A>(values: ReadonlyArray<A>) =>
  Arbitrary.map(Arbitrary.array(between(0, 1_000_000), { minLength: values.length, maxLength: values.length }), keys =>
    values.map((value, index) => [keys[index] ?? 0, index, value] as const).sort((a, b) => a[0] - b[0] || a[1] - b[1]).map(([, , value]) => value))
export const constantFrom = <A>(values: ReadonlyArray<A>) => Arbitrary.map(between(0, values.length - 1), index => values[index]!)
export const oneOf = <A>(...arbitraries: ReadonlyArray<Arbitrary.Arbitrary<A>>) =>
  Arbitrary.flatMap(between(0, arbitraries.length - 1), index => arbitraries[index]!)
