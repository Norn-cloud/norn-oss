/**
 * Typed TypeScript authoring builder for `norn.datalog.v1` recursive
 * stratified Datalog programs (`crates/norn-datalog`, `#46`).
 *
 * Authors never write raw Prolog strings or untyped JSON: typed predicate
 * declarations check arity at compile time and compile directly to canonical
 * `norn.datalog.v1` JSON IR for custom conflict-of-interest, circular-audit,
 * delegation, blast-radius, or goal-cascade rules.
 */
import type { Json } from "../canonical.ts"

export type DatalogMode = "validation" | "entailment"
export type RelationKind = "input" | "derived"
export type AggregateKind = "min" | "max" | "sum" | "count"

export type DatalogTerm =
  | { readonly kind: "variable"; readonly value: string }
  | { readonly kind: "constant"; readonly value: string | boolean }
  | { readonly kind: "aggregate"; readonly value: AggregateKind }

export interface TypedPredicate<Arity extends number = number> {
  readonly name: string
  readonly arity: Arity
  readonly kind: RelationKind
}

export interface DatalogAtom {
  readonly predicate: string
  readonly terms: ReadonlyArray<DatalogTerm>
}

export type DatalogLiteral =
  | { readonly kind: "positive"; readonly atom: DatalogAtom }
  | { readonly kind: "negative"; readonly atom: DatalogAtom }

export interface DatalogRule {
  readonly id: string
  readonly mode: DatalogMode
  readonly head: DatalogAtom
  readonly body: ReadonlyArray<DatalogLiteral>
}

export interface DatalogProgram {
  readonly version: "norn.datalog.v1"
  readonly predicates: ReadonlyArray<TypedPredicate>
  readonly rules: ReadonlyArray<DatalogRule>
}

type TupleOf<T, N extends number, R extends ReadonlyArray<T> = []> = R["length"] extends N
  ? R
  : TupleOf<T, N, readonly [...R, T]>

/** Declare an input or derived predicate with compile-time checked arity. */
export const predicate = <const N extends number>(
  name: string,
  arity: N,
  kind: RelationKind,
): TypedPredicate<N> => ({ name, arity, kind })

/** Reference a Datalog logic variable (e.g. `v("Principal")`). */
export const v = (name: string): DatalogTerm => ({ kind: "variable", value: name })

/** Reference a Datalog constant scalar (`string | boolean`). */
export const lit = (value: string | boolean): DatalogTerm => ({ kind: "constant", value })

/** Construct a typed atom whose argument count is enforced against `pred.arity`. */
export const atom = <N extends number>(
  pred: TypedPredicate<N>,
  ...terms: TupleOf<DatalogTerm, N>
): DatalogAtom => ({
  predicate: pred.name,
  terms,
})

/** Positive literal in a rule body. */
export const pos = (a: DatalogAtom): DatalogLiteral => ({ kind: "positive", atom: a })

/** Stratified negative literal (`NOT atom`) in a rule body. */
export const neg = (a: DatalogAtom): DatalogLiteral => ({ kind: "negative", atom: a })

/** Construct a typed Datalog rule. */
export const rule = (
  id: string,
  head: DatalogAtom,
  body: ReadonlyArray<DatalogLiteral>,
  mode: DatalogMode = "entailment",
): DatalogRule => ({ id, mode, head, body })

/** Construct a canonical `norn.datalog.v1` program. */
export function program(
  predicates: ReadonlyArray<TypedPredicate>,
  rules: ReadonlyArray<DatalogRule>,
): DatalogProgram {
  return { version: "norn.datalog.v1", predicates, rules }
}

/** Lower a typed `DatalogProgram` to canonical JSON IR. */
export const lowerDatalogProgram = (prog: DatalogProgram): Json => prog as unknown as Json

/**
 * Reusable typed template for transitive conflict-of-interest & circular
 * ratification rules (e.g. subordinate-approves-superior, circular audits,
 * or custom domain conflict edges like `related_party`).
 */
export function coiHierarchyAndCycleProgram(extraRules: ReadonlyArray<DatalogRule> = []): DatalogProgram {
  const reportsTo = predicate("reports_to", 2, "input")
  const approves = predicate("approves", 2, "input")
  const audits = predicate("audits", 2, "input")
  const ratifies = predicate("ratifies", 2, "derived")
  const ancestorOf = predicate("ancestor_of", 2, "derived")
  const ratifyReach = predicate("ratify_reach", 2, "derived")
  const coiHierarchy = predicate("coi_hierarchy", 2, "derived")
  const coiCycle = predicate("coi_cycle", 1, "derived")

  return program(
    [reportsTo, approves, audits, ratifies, ancestorOf, ratifyReach, coiHierarchy, coiCycle],
    [
      rule("ratifies_approves", atom(ratifies, v("A"), v("B")), [pos(atom(approves, v("A"), v("B")))]),
      rule("ratifies_audits", atom(ratifies, v("A"), v("B")), [pos(atom(audits, v("A"), v("B")))]),
      rule("ancestor_base", atom(ancestorOf, v("Sup"), v("Sub")), [pos(atom(reportsTo, v("Sub"), v("Sup")))]),
      rule("ancestor_step", atom(ancestorOf, v("Top"), v("Sub")), [
        pos(atom(reportsTo, v("Mid"), v("Top"))),
        pos(atom(ancestorOf, v("Mid"), v("Sub"))),
      ]),
      rule("coi_hierarchy_rule", atom(coiHierarchy, v("Sub"), v("Sup")), [
        pos(atom(ancestorOf, v("Sup"), v("Sub"))),
        pos(atom(ratifies, v("Sub"), v("Sup"))),
      ]),
      rule("ratify_reach_base", atom(ratifyReach, v("A"), v("B")), [pos(atom(ratifies, v("A"), v("B")))]),
      rule("ratify_reach_step", atom(ratifyReach, v("A"), v("C")), [
        pos(atom(ratifies, v("A"), v("B"))),
        pos(atom(ratifyReach, v("B"), v("C"))),
      ]),
      rule("coi_cycle_rule", atom(coiCycle, v("A")), [pos(atom(ratifyReach, v("A"), v("A")))]),
      ...extraRules,
    ],
  )
}
