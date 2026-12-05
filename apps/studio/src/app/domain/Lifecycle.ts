import { Schema } from "effect"

const Count = Schema.NumberFromString

export const FacetValue = Schema.Struct({ value: Schema.Union([Schema.String, Schema.Boolean]), count: Count })

export const Facets = Schema.Struct({
  rows: Count,
  lowerBound: Schema.Boolean,
  facets: Schema.Array(Schema.Struct({ property: Schema.String, values: Schema.Array(FacetValue), otherRows: Count, nulls: Count })),
})
export type Facets = typeof Facets.Type

export interface LifecycleShape {
  readonly property: string
  readonly initial: readonly string[]
  readonly terminal?: readonly string[] | undefined
  readonly transitions?: readonly { readonly id: string; readonly from: readonly string[]; readonly to: string }[] | undefined
}

export const declaredStates = (lifecycle: LifecycleShape): readonly string[] =>
  [...new Set([...lifecycle.initial, ...(lifecycle.terminal ?? []), ...(lifecycle.transitions ?? []).flatMap(({ from, to }) => [...from, to])])]

export const columnsOf = (lifecycle: LifecycleShape, states: readonly string[] = declaredStates(lifecycle)): readonly (readonly string[])[] => {
  const depth = new Map<string, number>(lifecycle.initial.map((state) => [state, 0]))
  const queue = [...lifecycle.initial]
  for (let at = queue.shift(); at !== undefined; at = queue.shift()) {
    const here = depth.get(at) ?? 0
    for (const { from, to } of lifecycle.transitions ?? []) {
      if (from.includes(at) && !depth.has(to)) {
        depth.set(to, here + 1)
        queue.push(to)
      }
    }
  }
  const deepest = Math.max(-1, ...depth.values())
  const columns: string[][] = Array.from({ length: deepest + 1 }, () => [])
  const unreachable: string[] = []
  for (const state of states) {
    const at = depth.get(state)
    if (at === undefined) unreachable.push(state)
    else columns[at]?.push(state)
  }
  return unreachable.length === 0 ? columns : [...columns, unreachable]
}

export const countsOf = (facets: Facets, property: string): ReadonlyMap<string, number> =>
  new Map((facets.facets.find((facet) => facet.property === property)?.values ?? []).map(({ value, count }) => [String(value), count]))

export const stateWords = (id: string): string => {
  const words = id.replaceAll(/[_-]/g, " ")
  return words.charAt(0).toUpperCase() + words.slice(1)
}
