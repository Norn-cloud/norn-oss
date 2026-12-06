import type { Artifact } from "../../../lib/wire.ts"
import type { Origin } from "./Check.ts"
import { freshName, type CanvasEdge, type CanvasNode, type Graph } from "./Graph.ts"
import { treeOf, type Lifecycle, type Transition } from "./Tree.ts"

export interface LifecycleRef {
  readonly artifactId: string
  readonly objectType: string
  readonly index: number
  readonly property: string
}

export const STATE_W = 168
export const STATE_H = 56
const COLUMN = 280
const ROW = 150

const objectTypeOf = (envelope: Artifact) => (envelope.kind === "entity" && "objectType" in envelope.payload ? envelope.payload.objectType : undefined)

export const lifecyclesIn = (definitions: readonly Artifact[]): LifecycleRef[] =>
  definitions.flatMap((envelope) => {
    const objectType = objectTypeOf(envelope)
    return (objectType?.lifecycles ?? []).map(({ property }, index) => ({ artifactId: envelope.artifactId, objectType: objectType?.name ?? "", index, property }))
  })

export const refKey = (ref: LifecycleRef): string => `${ref.artifactId}:${ref.index}`

const yes = (flag: boolean): string => (flag ? "yes" : "")

export const edgeId = (transition: string, from: string): string => `${transition}:${from}`

export const stepKey = (edge: CanvasEdge): string => JSON.stringify([edge.config["transition"] || edge.id, edge.target, edge.config["guards"] ?? "", edge.config["description"] ?? ""])

const enumValues = (envelope: Artifact, property: string): readonly string[] => {
  const type = objectTypeOf(envelope)?.properties?.find(({ id }) => id === property)?.type
  return type !== undefined && type.kind === "enum" ? type.values.map(({ value }) => value) : []
}

const placed = (lifecycle: Lifecycle): ReadonlyMap<string, { readonly column: number; readonly row: number }> =>
  new Map(treeOf(lifecycle).nodes.flatMap((node) => (node.kind === "state" ? [[node.state, { column: node.column / 2, row: node.row }] as const] : [])))

const position = (at: { readonly column: number; readonly row: number }): CanvasNode["position"] => ({ x: at.column * COLUMN, y: at.row * ROW })

export function decompile(envelope: Artifact, ref: LifecycleRef): Graph {
  const lifecycle = objectTypeOf(envelope)?.lifecycles?.[ref.index]
  if (lifecycle === undefined) return { nodes: [], edges: [] }
  const declared = enumValues(envelope, ref.property)
  const states = declared.length > 0 ? declared : [...new Set([...lifecycle.initial, ...(lifecycle.transitions ?? []).flatMap(({ from, to }) => [...from, to])])]
  const at = placed(lifecycle)
  const lastColumn = Math.max(0, ...[...at.values()].map(({ column }) => column)) + 1
  const nodes: CanvasNode[] = states.map((state, row) => ({
    id: state,
    kind: "state",
    position: position(at.get(state) ?? { column: lastColumn, row }),
    config: {
      initial: yes(lifecycle.initial.includes(state)),
      terminal: yes(lifecycle.terminal?.includes(state) === true),
      immutable: yes(lifecycle.immutable?.includes(state) === true),
    },
  }))
  const edges: CanvasEdge[] = (lifecycle.transitions ?? []).flatMap((transition) =>
    transition.from.map((from) => ({
      id: edgeId(transition.id, from),
      source: from,
      sourcePort: "out",
      target: transition.to,
      targetPort: "in",
      config: { transition: transition.id, guards: (transition.guards ?? []).join("\n"), description: transition.description ?? "" },
    })),
  )
  return { nodes, edges }
}

const flagged = (graph: Graph, flag: string): string[] => graph.nodes.filter(({ config }) => config[flag] === "yes").map(({ id }) => id)

const transitionsOf = (graph: Graph, at: string, origins: Origin[]): Transition[] => {
  const groups = new Map<string, CanvasEdge[]>()
  for (const edge of graph.edges) groups.set(stepKey(edge), [...(groups.get(stepKey(edge)) ?? []), edge])
  return [...groups.values()].flatMap((edges, index) => {
    const first = edges[0]
    if (first === undefined) return []
    const id = first.config["transition"] || first.id
    edges.forEach((edge, member) => origins.push({ pointer: `${at}/transitions/${index}/from/${member}`, edge: edge.id }))
    origins.push({ pointer: `${at}/transitions/${index}`, edge: first.id })
    const guards = (first.config["guards"] ?? "").split("\n").map((guard) => guard.trim()).filter((guard) => guard !== "")
    const description = (first.config["description"] ?? "").trim()
    return [{ id, from: edges.map(({ source }) => source), to: first.target, ...(guards.length > 0 ? { guards } : {}), ...(description === "" ? {} : { description }) }]
  })
}

export function lifecycleOf(original: Lifecycle, graph: Graph, at: string, origins: Origin[]): Lifecycle {
  const transitions = transitionsOf(graph, at, origins)
  const initial = flagged(graph, "initial")
  const terminal = flagged(graph, "terminal")
  const immutable = flagged(graph, "immutable")
  const { terminal: _terminal, immutable: _immutable, ...rest } = original
  const lists: readonly (readonly [string, readonly string[]])[] = [["initial", initial], ["terminal", terminal], ["immutable", immutable]]
  for (const [member, list] of lists) list.forEach((state, index) => origins.push({ pointer: `${at}/${member}/${index}`, node: state }))
  return { ...rest, initial, transitions, ...(terminal.length > 0 ? { terminal } : {}), ...(immutable.length > 0 ? { immutable } : {}) }
}

export function compile(envelope: Artifact, ref: LifecycleRef, graph: Graph): { readonly envelope: Artifact; readonly origins: readonly Origin[] } {
  if (envelope.kind !== "entity" || !("objectType" in envelope.payload)) return { envelope, origins: [] }
  const objectType = envelope.payload.objectType
  const original = objectType.lifecycles?.[ref.index]
  if (original === undefined) return { envelope, origins: [] }
  const at = `/payload/objectType/lifecycles/${ref.index}`
  const origins: Origin[] = [{ pointer: at }]
  const lifecycle = lifecycleOf(original, graph, at, origins)
  const states = graph.nodes.filter(({ kind }) => kind === "state")
  const propertyIndex = objectType.properties?.findIndex(({ id }) => id === ref.property) ?? -1
  const properties = objectType.properties?.map((property, index) => {
    if (index !== propertyIndex || property.type.kind !== "enum") return property
    const kept = new Map(property.type.values.map((value) => [value.value, value]))
    states.forEach(({ id }, member) => origins.push({ pointer: `/payload/objectType/properties/${propertyIndex}/type/values/${member}`, node: id }))
    return { ...property, type: { ...property.type, values: states.map(({ id }) => kept.get(id) ?? { value: id }) } }
  })
  const next: Artifact = {
    ...envelope,
    payload: {
      ...envelope.payload,
      objectType: { ...objectType, lifecycles: (objectType.lifecycles ?? []).map((other, index) => (index === ref.index ? lifecycle : other)), ...(properties === undefined ? {} : { properties }) },
    },
  }
  return { envelope: next, origins }
}

export function tidy(graph: Graph): Graph {
  const origins: Origin[] = []
  const lifecycle = lifecycleOf({ property: "", initial: [] }, graph, "", origins)
  const at = placed(lifecycle)
  const lastColumn = Math.max(0, ...[...at.values()].map(({ column }) => column)) + 1
  return { ...graph, nodes: graph.nodes.map((node, row) => ({ ...node, position: position(at.get(node.id) ?? { column: lastColumn, row }) })) }
}

export const newStep = (graph: Graph, source: string, target: string): CanvasEdge => {
  const transition = freshName(graph.edges.map(({ config }) => config["transition"] ?? ""), `${source}_to_${target}`)
  return { id: freshName(graph.edges.map(({ id }) => id), edgeId(transition, source)), source, target, sourcePort: "out", targetPort: "in", config: { transition, guards: "", description: "" } }
}
