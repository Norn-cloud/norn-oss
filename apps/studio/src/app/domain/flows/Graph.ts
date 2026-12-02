import { Schema } from "effect"

const Config = Schema.Record(Schema.String, Schema.String)

export const CanvasNode = Schema.Struct({
  id: Schema.String,
  kind: Schema.String,
  position: Schema.Struct({ x: Schema.Number, y: Schema.Number }),
  config: Config,
})
export type CanvasNode = typeof CanvasNode.Type

export const CanvasEdge = Schema.Struct({
  id: Schema.String,
  source: Schema.String,
  sourcePort: Schema.String,
  target: Schema.String,
  targetPort: Schema.String,
  config: Config,
})
export type CanvasEdge = typeof CanvasEdge.Type

export const Graph = Schema.Struct({ nodes: Schema.Array(CanvasNode), edges: Schema.Array(CanvasEdge) })
export type Graph = typeof Graph.Type

export const History = Schema.Struct({ past: Schema.Array(Graph), present: Graph, future: Schema.Array(Graph) })
export type History = typeof History.Type

export const Selection = Schema.Struct({ nodes: Schema.Array(Schema.String), edges: Schema.Array(Schema.String) })
export type Selection = typeof Selection.Type

export const NOTHING: Selection = { nodes: [], edges: [] }

export const addNode = (graph: Graph, node: CanvasNode): Graph => ({ ...graph, nodes: [...graph.nodes, node] })

export function remove(graph: Graph, nodes: readonly string[], edges: readonly string[] = []): Graph {
  const gone = new Set(nodes)
  return {
    nodes: graph.nodes.filter(({ id }) => !gone.has(id)),
    edges: graph.edges.filter(({ id, source, target }) => !edges.includes(id) && !gone.has(source) && !gone.has(target)),
  }
}

const changes = (current: Readonly<Record<string, string>>, config: Readonly<Record<string, string>>): boolean => Object.entries(config).some(([key, value]) => current[key] !== value)

export const configureNode = (graph: Graph, id: string, config: Readonly<Record<string, string>>): Graph =>
  graph.nodes.some((node) => node.id === id && changes(node.config, config))
    ? { ...graph, nodes: graph.nodes.map((node) => (node.id === id ? { ...node, config: { ...node.config, ...config } } : node)) }
    : graph

export const configureEdges = (graph: Graph, ids: readonly string[], config: Readonly<Record<string, string>>): Graph =>
  graph.edges.some((edge) => ids.includes(edge.id) && changes(edge.config, config))
    ? { ...graph, edges: graph.edges.map((edge) => (ids.includes(edge.id) ? { ...edge, config: { ...edge.config, ...config } } : edge)) }
    : graph

export const moveNode = (graph: Graph, id: string, position: CanvasNode["position"]): Graph => ({
  ...graph,
  nodes: graph.nodes.map((node) => (node.id === id ? { ...node, position } : node)),
})

export function renameNode(graph: Graph, from: string, to: string): Graph {
  if (from === to || graph.nodes.some(({ id }) => id === to)) return graph
  const swap = (id: string) => (id === from ? to : id)
  return {
    nodes: graph.nodes.map((node) => (node.id === from ? { ...node, id: to } : node)),
    edges: graph.edges.map((edge) => ({ ...edge, source: swap(edge.source), target: swap(edge.target) })),
  }
}

export function freshName(used: Iterable<string>, stem: string): string {
  const taken = new Set(used)
  for (let n = 1; ; n += 1) {
    const name = n === 1 ? stem : `${stem}_${n}`
    if (!taken.has(name)) return name
  }
}

export const freshId = (graph: Graph, stem: string): string => freshName(graph.nodes.map(({ id }) => id), stem)

export const retarget = (graph: Graph, id: string, target: string): Graph =>
  graph.nodes.some((node) => node.id === target) ? { ...graph, edges: graph.edges.map((edge) => (edge.id === id ? { ...edge, target } : edge)) } : graph

export const history = (present: Graph): History => ({ past: [], present, future: [] })

export const commit = (state: History, next: Graph): History => (next === state.present ? state : { past: [...state.past, state.present], present: next, future: [] })

export const replace = (state: History, next: Graph): History => ({ ...state, present: next })

export const checkpoint = (state: History): History => ({ past: [...state.past, state.present], present: state.present, future: [] })

export function undo(state: History): History {
  const previous = state.past.at(-1)
  return previous === undefined ? state : { past: state.past.slice(0, -1), present: previous, future: [state.present, ...state.future] }
}

export function redo(state: History): History {
  const [next, ...rest] = state.future
  return next === undefined ? state : { past: [...state.past, state.present], present: next, future: rest }
}
