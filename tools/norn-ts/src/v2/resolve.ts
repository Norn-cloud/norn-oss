import { mint } from "./brand.ts"
import type { Expr, Native, Operand } from "./builders.ts"

type Candidates = Readonly<Record<string, Expr<unknown>>>
type SourceOf<C> = keyof C & string
type Held<S> = S extends Expr<infer V> ? Exclude<V, null> : never
type HeldBy<C> = { readonly [K in keyof C]: Held<C[K]> }[keyof C]
type Agreeing<C> = { readonly [K in keyof C]: [HeldBy<C>] extends [Held<C[K]>] ? unknown : never }
type Listed<P> = P extends ReadonlyArray<infer S> ? S & string : P & string
type Present<C, P> = { readonly [K in Listed<P> & keyof C]: Native<Held<C[K]>> }
type Reason<R extends string> = "" extends R ? never : R
type ReviewReason<R extends string> = R extends "missing" | "conflict" | "currency_mismatch" ? never : Reason<R>

/** Required fields: `kind`, `reason`. */
export interface Review {
  readonly kind: "review"
  readonly reason: string
}

/** Required fields: `value`, `source`, `outcome`, `reason`, `disagreed`. */
export interface Resolution<Source extends string, V> {
  readonly value: Native<V | null>
  readonly source: Native<Source | null>
  readonly outcome: Native<"settled" | "review">
  readonly reason: Native<string | null>
  readonly disagreed: Native<boolean>
}

/** Required fields: `onConflict`. */
export interface ConflictPolicy<C> {
  readonly onConflict: {
    (mode: "review"): Resolution<SourceOf<C>, HeldBy<C>>
    <const R extends string>(mode: "preferHighest", reason: Reason<R>): Resolution<SourceOf<C>, HeldBy<C>>
  }
}

/** Required fields: `onMissing`. */
export interface RankedSources<C> extends ConflictPolicy<C> {
  readonly onMissing: (mode: "useNext" | "review") => ConflictPolicy<C>
}

/** Required fields: `fallback`. */
export interface UnrankedSources<C, Left extends string> {
  readonly fallback: <const S extends Left>(next: S) => SourceOrder<C, Exclude<Left, S>>
}

export type SourceOrder<C, Left extends string> = [Left] extends [never] ? RankedSources<C> : UnrankedSources<C, Left>

/** Required fields: `when`, `prefer`. */
export interface ResolutionPolicy<C> {
  readonly when: <const P extends SourceOf<C> | readonly [SourceOf<C>, ...SourceOf<C>[]]>(
    present: P,
    holds: (present: Present<C, P>) => Operand<boolean>,
    winner: NoInfer<Listed<P>> | Review,
  ) => ResolutionPolicy<C>
  readonly prefer: <const S extends SourceOf<C>>(first: S) => SourceOrder<C, Exclude<SourceOf<C>, S>>
}

type Steps = ReadonlyArray<readonly [string, ...unknown[]]>

const settle = (steps: Steps) => {
  const field = (name: string) => ({ op: "resolve", args: [steps, name] })
  return {
    value: field("value"),
    source: field("source"),
    outcome: field("outcome"),
    reason: field("reason"),
    disagreed: field("disagreed"),
  }
}

const chain = (steps: Steps): unknown => {
  const link = (name: string) => (...args: ReadonlyArray<unknown>) => chain([...steps, [name, ...args]])
  return {
    when: link("when"),
    prefer: link("prefer"),
    fallback: link("fallback"),
    onMissing: link("onMissing"),
    onConflict: (...args: ReadonlyArray<unknown>) => settle([...steps, ["onConflict", ...args]]),
  }
}

export const resolve = <const C extends Candidates>(candidates: C & Agreeing<C>): ResolutionPolicy<C> =>
  mint<ResolutionPolicy<C>>(chain([["resolve", candidates]]))

export const review = <const R extends string>(reason: ReviewReason<R>): Review => ({ kind: "review", reason })
