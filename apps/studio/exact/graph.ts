export type GraphFact = { label: string; value: string; next: string }
export type GraphCard = { id: string; form: "card" | "pill" | "open"; tone: string; icon: string; title: string; lead: string; tag: string; facts: GraphFact[]; press: string; foot: string; footValue: string; footPress: string }
export type GraphLink = { id: string; from: string; to: string; label: string; insert: string; insertLabel: string; tone: string; dashed: boolean }
export type GraphFork = { from: string; label: string; press: string; insert: string; insertLabel: string }
export type GraphInput = { cards: GraphCard[]; links: GraphLink[]; forks: GraphFork[] }

export type GraphNode = GraphCard & { x: number; y: number; width: number; height: number; depth: number; above: string; abovePress: string; insert: string; insertLabel: string }
export type GraphEdge = { id: string; from: string; to: string; tone: string; dashed: boolean; d: string; startX: number; startY: number; endX: number; endY: number }
export type GraphLabel = { id: string; text: string; press: string; x: number; y: number; width: number }
export type GraphInsert = { id: string; label: string; x: number; y: number }
export type Graph = { width: number; height: number; dots: string; nodes: GraphNode[]; edges: GraphEdge[]; labels: GraphLabel[]; inserts: GraphInsert[] }

const cardWidth = 236, header = 42, port = 28, edge = 28, top = 44, pillHeight = 36, footHeight = 38, rowGap = 40, lane = 22, bandGap = 72, returnGap = 84
const measure = (value: string, size = 7.4) => Math.ceil([...value].length * size)
const factHeight = ({ label, value, next }: GraphFact) => 11 + 19 * Math.min(2, Math.max(1, Math.ceil(measure(value + (next ? " → " + next : ""), 6.9) / (cardWidth - 48 - measure(label, 6.9)))))
const size = (card: GraphCard) => card.form !== "pill" && (card.facts.length || card.foot)
  ? { width: cardWidth, height: header + (card.facts.length ? 10 : 0) + card.facts.reduce((sum, fact) => sum + factHeight(fact), 0) + (card.foot ? footHeight : 0) }
  : { width: !card.lead && !card.title ? pillHeight : Math.min(cardWidth, measure([card.lead, card.title].filter(Boolean).join(" ")) + (card.icon ? 48 : 30)), height: pillHeight }

type Point = [x: number, y: number]
function bend(points: Point[]) {
  const way = points.filter((point, index) => !index || point[0] !== points[index - 1]![0] || point[1] !== points[index - 1]![1])
  return way.map(([x, y], index) => {
    const before = way[index - 1], after = way[index + 1]
    if (!before) return `M${x} ${y}`
    if (!after) return `L${x} ${y}`
    const toward = ([a, b]: Point): Point => {
      const length = Math.abs(a - x) + Math.abs(b - y), reach = Math.min(12, length / 2)
      return [x + Math.sign(a - x) * reach, y + Math.sign(b - y) * reach]
    }
    const [enter, leave] = [toward(before), toward(after)]
    return `L${enter[0]} ${enter[1]}Q${x} ${y} ${leave[0]} ${leave[1]}`
  }).join("")
}

export function layoutGraph({ cards, links, forks }: GraphInput, room = Infinity): Graph {
  const sizes = new Map(cards.map(card => [card.id, size(card)]))
  const byId = new Map(cards.map(card => [card.id, card]))
  const flows = links.filter(link => byId.has(link.from) && byId.has(link.to))
  const column = new Map<string, number>()
  const open = new Set<string>()
  function depth(id: string): number {
    const known = column.get(id)
    if (known !== undefined) return known
    if (open.has(id)) throw Error("A graph cannot follow a line back to where it began: " + id)
    open.add(id)
    const found = Math.max(-1, ...flows.filter(link => link.to === id).map(link => depth(link.from))) + 1
    open.delete(id)
    column.set(id, found)
    return found
  }
  const placed = new Map<string, number>()
  const order: string[] = [], trunk = new Set<string>()
  let row = -1
  function place(id: string, at: number) {
    placed.set(id, at)
    order.push(id)
    let first = true
    for (const link of flows.filter(entry => entry.from === id)) {
      const parents = flows.filter(entry => entry.to === link.to)
      if (placed.has(link.to) || parents.find(entry => depth(entry.from) === depth(link.to) - 1)?.from !== id) continue
      if (!first) row++
      trunk.add(link.id)
      place(link.to, first ? at : row)
      first = false
    }
  }
  for (const card of cards) if (!flows.some(link => link.to === card.id)) place(card.id, ++row)
  for (const card of cards) if (!placed.has(card.id)) place(card.id, ++row)

  const columns: { width: number; gap: number; tail: number; pills: boolean }[] = []
  for (const id of order) {
    const col = depth(id), leaving = flows.filter(link => link.from === id), split = leaving.length > 1
    const label = forks.find(fork => fork.from === id)?.label ?? ""
    const branch = Math.max(0, ...leaving.map(link => link.label ? measure(link.label) + 26 : 0))
    const pills = leaving.length > 0 && leaving.every(link => byId.get(link.to)!.form === "pill")
    const tail = Math.max(64, label ? measure(label) + 32 : 0)
    const gap = !leaving.length ? 0 : split ? tail + Math.max(60, branch) : Math.max(tail, branch) - (pills && !leaving.some(link => link.insert) ? 32 : 0)
    const known = columns[col] ??= { width: 0, gap: 0, tail: 0, pills: true }
    known.width = Math.max(known.width, sizes.get(id)!.width)
    known.gap = Math.max(known.gap, gap)
    known.tail = Math.max(known.tail, leaving.length ? tail : 0)
    if (byId.get(id)!.form !== "pill") known.pills = false
  }
  const breaks = new Set<number>()
  let start = 0, x = edge
  for (let col = 0; col < columns.length; col++) {
    const { width, gap, tail } = columns[col]!
    if (col > start && x + width + tail > room) {
      let from = col
      while (columns[from]!.pills && from - 1 > start) from--
      if (!columns[from]!.pills) {
        breaks.add(from)
        start = from
        x = edge + returnGap
        for (let back = from; back < col; back++) x += columns[back]!.width + columns[back]!.gap
      }
    }
    x += width + gap
  }
  const band: number[] = [], columnX: number[] = []
  columns.reduce((at, { width, gap }, col) => {
    const fresh = breaks.has(col), left = fresh ? edge + returnGap : at
    band[col] = (band[col - 1] ?? 0) + Number(fresh)
    columnX[col] = left
    return left + width + gap
  }, edge)
  const extra = new Set(flows.filter(link => !trunk.has(link.id)).map(link => placed.get(link.to)))
  const rowY = new Map<string, number>(), bandTop: number[] = []
  let down = top
  for (let index = 0; index <= (band.at(-1) ?? 0); index++) {
    if (index) down += bandGap - rowGap
    bandTop[index] = down
    const members = order.filter(id => band[depth(id)] === index)
    for (const at of [...new Set(members.map(id => placed.get(id)!))].sort((a, b) => a - b)) {
      if (extra.has(at)) down += lane
      rowY.set(index + "/" + at, down)
      down += Math.max(...members.filter(id => placed.get(id) === at).map(id => sizes.get(id)!.height)) + rowGap
    }
  }

  const nodes: GraphNode[] = [], edges: GraphEdge[] = [], labels: GraphLabel[] = [], inserts: GraphInsert[] = []
  const spot = new Map<string, GraphNode>()
  const heading = (entry: GraphLink) => flows.find(link => link.from === entry.from) === entry
  for (const id of order) {
    const card = byId.get(id)!, link = flows.find(entry => entry.to === id && trunk.has(entry.id)), box = sizes.get(id)!
    const from = link && heading(link) ? forks.find(fork => fork.from === link.from) : undefined
    const node: GraphNode = {
      ...card, ...box, x: columnX[depth(id)]!, y: rowY.get(band[depth(id)] + "/" + placed.get(id))! + (box.height > pillHeight ? 0 : port - pillHeight / 2), depth: placed.get(id)!,
      above: from?.label || link?.label || "", abovePress: from?.press ?? "", insert: link?.insert || from?.insert || "", insertLabel: link?.insertLabel || from?.insertLabel || "",
    }
    spot.set(id, node)
    nodes.push(node)
  }
  const level = (node: GraphNode) => node.y + (node.height > pillHeight ? port : pillHeight / 2)
  for (const id of order) {
    const node = spot.get(id)!, leaving = flows.filter(link => link.from === id)
    if (!leaving.length) continue
    const fork = forks.find(entry => entry.from === id), text = fork?.label ?? ""
    const { width, gap, tail } = columns[depth(id)]!
    const right = node.x + node.width, y = level(node), side = columnX[depth(id)]! + width
    const wrapped = leaving.some(link => band[depth(link.to)] !== band[depth(id)])
    const split = leaving.length > 1, bus = split || wrapped ? side + tail : (right + side + gap) / 2
    const reach = split || wrapped ? bus : side + gap
    if (text) labels.push({ id: "label/" + id, text, press: fork!.press, x: Math.round((right + reach - measure(text) - 18) / 2), y: y - 46, width: measure(text) + 18 })
    if (fork?.insert) inserts.push({ id: fork.insert, label: fork.insertLabel, x: Math.round((right + reach) / 2), y })
    for (const link of leaving) {
      const target = spot.get(link.to)!, end = level(target), turn = target.x - (link.insert ? 62 : 24)
      const over = band[depth(link.to)] !== band[depth(id)], direct = trunk.has(link.id)
      const gutter = over ? bandTop[band[depth(link.to)]!]! - bandGap / 2 : target.y - 18
      const way: Point[] = direct && !over ? [[right, y], [bus, y], [bus, end], [target.x, end]]
        : [[right, y], [bus, y], [bus, gutter], [turn, gutter], [turn, end], [target.x, end]]
      edges.push({ id: link.id, from: id, to: link.to, tone: link.tone || node.tone, dashed: link.dashed, d: bend(end === y && direct && !over ? [[right, y], [target.x, end]] : way), startX: right, startY: y, endX: target.x, endY: end })
      if (link.insert) inserts.push({ id: link.insert, label: link.insertLabel, x: Math.round(((split && !over ? bus : over ? turn : right) + target.x) / 2), y: end })
      if (link.label) labels.push({ id: "label/" + link.id, text: link.label, press: "", x: Math.round((split && !over ? bus : over ? turn : right) + 8), y: end - 40, width: measure(link.label) + 18 })
    }
  }
  const width = Math.max(...nodes.map(node => node.x + node.width), ...edges.map(line => line.startX + 80), 0) + edge
  const height = Math.max(...nodes.map(node => node.y + node.height), 0) + edge
  return { width, height, dots: Array.from({ length: 90 }, (_, index) => `M10 ${10 + index * 20}H3000`).join(""), nodes, edges, labels, inserts }
}
