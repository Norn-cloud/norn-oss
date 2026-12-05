export interface GraphNodeInput {
  readonly id: string
  readonly order: string
}

export interface GraphEdgeInput {
  readonly id: string
  readonly from: string
  readonly to: string
}

export interface Placed {
  readonly id: string
  readonly x: number
  readonly y: number
  readonly layer: number
}

export interface Routed {
  readonly id: string
  readonly from: string
  readonly to: string
  readonly path: string
  readonly labelX: number
  readonly labelY: number
}

export interface Layout {
  readonly nodes: ReadonlyMap<string, Placed>
  readonly edges: readonly Routed[]
  readonly width: number
  readonly height: number
}

export interface LayoutSize {
  readonly nodeWidth: number
  readonly nodeHeight: number
  readonly gapX: number
  readonly gapY: number
}

const layersOf = (nodes: readonly GraphNodeInput[], edges: readonly GraphEdgeInput[]): ReadonlyMap<string, number> => {
  const known = new Set(nodes.map(({ id }) => id))
  const out = new Map<string, string[]>()
  for (const { from, to } of edges) {
    if (!known.has(from) || !known.has(to) || from === to) continue
    out.set(from, [...(out.get(from) ?? []), to])
  }
  const targeted = new Set(edges.filter(({ from, to }) => from !== to && known.has(from)).map(({ to }) => to))
  const layer = new Map<string, number>()
  const place = (id: string, depth: number, path: ReadonlySet<string>) => {
    if (path.has(id) || depth > known.size || (layer.get(id) ?? -1) >= depth) return
    layer.set(id, depth)
    const next = new Set([...path, id])
    for (const target of out.get(id) ?? []) place(target, depth + 1, next)
  }
  for (const { id } of nodes) if (!targeted.has(id)) place(id, 0, new Set())
  for (const { id } of nodes) if (!layer.has(id)) place(id, 0, new Set())
  return layer
}

export const layered = (nodes: readonly GraphNodeInput[], edges: readonly GraphEdgeInput[], size: LayoutSize): Layout => {
  const layer = layersOf(nodes, edges)
  const rows = new Map<number, GraphNodeInput[]>()
  for (const node of [...nodes].sort((a, b) => a.order.localeCompare(b.order))) {
    const at = layer.get(node.id) ?? 0
    rows.set(at, [...(rows.get(at) ?? []), node])
  }
  const position = new Map<string, number>()
  const neighbours = (id: string): readonly string[] => edges.flatMap(({ from, to }) => (to === id ? [from] : from === id ? [to] : []))
  const depths = [...rows.keys()].sort((a, b) => a - b)
  for (const depth of depths) {
    const row = rows.get(depth) ?? []
    const weight = (node: GraphNodeInput, index: number): number => {
      const above = neighbours(node.id).flatMap((other) => {
        const at = position.get(other)
        return at === undefined || (layer.get(other) ?? 0) >= depth ? [] : [at]
      })
      return above.length === 0 ? index : above.reduce((sum, at) => sum + at, 0) / above.length
    }
    const ordered = row.map((node, index) => ({ node, weight: weight(node, index) })).sort((a, b) => a.weight - b.weight || a.node.order.localeCompare(b.node.order))
    ordered.forEach(({ node }, index) => position.set(node.id, index))
    rows.set(depth, ordered.map(({ node }) => node))
  }
  const widest = Math.max(1, ...[...rows.values()].map((row) => row.length))
  const width = widest * size.nodeWidth + (widest - 1) * size.gapX
  const placed = new Map<string, Placed>()
  for (const depth of depths) {
    const row = rows.get(depth) ?? []
    const rowWidth = row.length * size.nodeWidth + (row.length - 1) * size.gapX
    const start = (width - rowWidth) / 2
    row.forEach((node, index) => placed.set(node.id, { id: node.id, layer: depth, x: start + index * (size.nodeWidth + size.gapX), y: depth * (size.nodeHeight + size.gapY) }))
  }
  const height = depths.length === 0 ? size.nodeHeight : (Math.max(...depths) + 1) * size.nodeHeight + Math.max(...depths) * size.gapY
  const routed = edges.flatMap((edge): Routed[] => {
    const from = placed.get(edge.from)
    const to = placed.get(edge.to)
    if (from === undefined || to === undefined || edge.from === edge.to) return []
    const x1 = from.x + size.nodeWidth / 2
    const x2 = to.x + size.nodeWidth / 2
    if (to.layer > from.layer) {
      const y1 = from.y + size.nodeHeight
      const y2 = to.y
      const bend = (y2 - y1) / 2
      return [{ ...edge, path: `M ${x1} ${y1} C ${x1} ${y1 + bend} ${x2} ${y2 - bend} ${x2} ${y2}`, labelX: (x1 + x2) / 2, labelY: (y1 + y2) / 2 }]
    }
    if (to.layer === from.layer) {
      const y = from.y + size.nodeHeight
      const sag = size.gapY * 0.6
      return [{ ...edge, path: `M ${x1} ${y} C ${x1} ${y + sag} ${x2} ${y + sag} ${x2} ${y}`, labelX: (x1 + x2) / 2, labelY: y + sag * 0.75 }]
    }
    const y1 = from.y
    const y2 = to.y + size.nodeHeight
    const side = Math.max(from.x, to.x) + size.nodeWidth + size.gapX / 2
    return [{ ...edge, path: `M ${x1} ${y1} C ${side} ${y1 - size.gapY} ${side} ${y2 + size.gapY} ${x2} ${y2}`, labelX: side - size.gapX / 4, labelY: (y1 + y2) / 2 }]
  })
  return { nodes: placed, edges: routed, width, height }
}

export const clip = (text: string, max: number): string => (text.length <= max ? text : `${text.slice(0, Math.max(1, max - 1)).trimEnd()}…`)
