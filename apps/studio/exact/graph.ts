import type { IdentityMark } from "./identity.ts"

export type GraphFact = { label: string; value: string; next: string; note: string; press: string }
export type GraphCard = { id: string; form: "card" | "pill" | "open"; tone: string; icon: string; look: IdentityMark[]; title: string; lead: string; tag: string; facts: GraphFact[]; press: string; foot: string; footValue: string; footPress: string }
export type GraphLink = { id: string; from: string; to: string; label: string; insert: string; insertLabel: string; tone: string; dashed: boolean; back: boolean; weight: number; press: string }
export type GraphFork = { from: string; label: string; press: string; insert: string; insertLabel: string }
export type GraphInput = { cards: GraphCard[]; links: GraphLink[]; forks: GraphFork[] }

export const fact = (label: string, value: string, rest: Partial<GraphFact> = {}): GraphFact => ({ label, value, next: "", note: "", press: "", ...rest })
export const link = (id: string, from: string, to: string, rest: Partial<GraphLink> = {}): GraphLink => ({ id, from, to, label: "", insert: "", insertLabel: "", tone: "", dashed: false, back: false, weight: 0, press: "", ...rest })
export const pill = (id: string, rest: Partial<GraphCard>): GraphCard => ({ id, form: "pill", tone: "neutral", icon: "", look: [], title: "", lead: "", tag: "", facts: [], press: "", foot: "", footValue: "", footPress: "", ...rest })

export type GraphNode = GraphCard & { x: number; y: number; width: number; height: number; depth: number; above: string; abovePress: string; insert: string; insertLabel: string }
export type GraphEdge = { id: string; from: string; to: string; tone: string; dashed: boolean; weight: number; arrow: string; d: string; startX: number; startY: number; endX: number; endY: number }
export type GraphLabel = { id: string; text: string; press: string; reads: boolean; x: number; y: number; width: number; height: number }
export type GraphInsert = { id: string; label: string; x: number; y: number }
export type Graph = { width: number; height: number; dots: string; nodes: GraphNode[]; edges: GraphEdge[]; labels: GraphLabel[]; inserts: GraphInsert[] }

const cardWidth = 236, header = 42, port = 28, edge = 28, top = 44, pillHeight = 36, footHeight = 38, rowGap = 40, lane = 22, bandGap = 72, returnGap = 84, shelf = 28
const measure = (value: string, size = 7.4) => Math.ceil([...value].length * size)
const factHeight = ({ label, value, next, note }: GraphFact) => 11 + (note ? 17 : 0) + 19 * Math.min(2, Math.max(1, Math.ceil(measure(value + (next ? " → " + next : ""), 6.9) / (cardWidth - 48 - measure(label, 6.9)))))
const size = (card: GraphCard) => card.form !== "pill" && (card.facts.length || card.foot)
  ? { width: cardWidth, height: header + (card.facts.length ? 10 : 0) + card.facts.reduce((sum, fact) => sum + factHeight(fact), 0) + (card.foot ? footHeight : 0) }
  : { width: !card.lead && !card.title ? pillHeight : Math.min(cardWidth, measure([card.lead, card.title].filter(Boolean).join(" ")) + (card.icon || card.look.length ? 48 : 30)), height: pillHeight }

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

function loops(cards: GraphCard[], links: GraphLink[]) {
  const back = new Set(links.filter(link => link.back || link.from === link.to).map(link => link.id))
  const done = new Set<string>(), open = new Set<string>()
  function follow(id: string) {
    open.add(id)
    for (const link of links) if (link.from === id && !back.has(link.id)) {
      if (open.has(link.to)) back.add(link.id)
      else if (!done.has(link.to)) follow(link.to)
    }
    open.delete(id)
    done.add(id)
  }
  for (const card of cards) if (!done.has(card.id)) follow(card.id)
  return back
}

export function layoutGraph({ cards, links, forks }: GraphInput, room = Infinity): Graph {
  const sizes = new Map(cards.map(card => [card.id, size(card)]))
  const byId = new Map(cards.map(card => [card.id, card]))
  const known = links.filter(link => byId.has(link.from) && byId.has(link.to))
  const back = loops(cards, known)
  const flows = known.filter(link => !back.has(link.id)), returns = known.filter(link => back.has(link.id))
  const alone = known.length ? cards.filter(card => !known.some(link => link.from === card.id || link.to === card.id)) : cards.slice(1)
  const joined = cards.filter(card => !alone.includes(card))
  const column = new Map<string, number>()
  function depth(id: string): number {
    const known = column.get(id)
    if (known !== undefined) return known
    const found = Math.max(-1, ...flows.filter(link => link.to === id).map(link => depth(link.from))) + 1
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
  for (const card of joined) if (!flows.some(link => link.to === card.id)) place(card.id, ++row)
  for (const card of joined) if (!placed.has(card.id)) place(card.id, ++row)

  const columns: { width: number; gap: number; tail: number; compact: boolean }[] = []
  for (const id of order) {
    const col = depth(id), leaving = flows.filter(link => link.from === id), split = leaving.length > 1
    const label = forks.find(fork => fork.from === id)?.label ?? ""
    const branch = Math.max(0, ...leaving.map(link => link.label ? measure(link.label) + 26 : 0))
    const compact = leaving.length > 0 && leaving.every(link => byId.get(link.to)!.form === "pill")
    const tail = Math.max(64, label ? measure(label) + 32 : 0)
    const gap = !leaving.length ? 0 : split ? tail + Math.max(60, branch) : Math.max(tail, branch) - (compact && !leaving.some(link => link.insert) ? 32 : 0)
    const slot = columns[col] ??= { width: 0, gap: 0, tail: 0, compact: true }
    slot.width = Math.max(slot.width, sizes.get(id)!.width)
    slot.gap = Math.max(slot.gap, gap)
    slot.tail = Math.max(slot.tail, leaving.length ? tail : 0)
    if (byId.get(id)!.form !== "pill") slot.compact = false
  }
  const breaks = new Set<number>()
  let start = 0, x = edge
  for (let col = 0; col < columns.length; col++) {
    const { width, gap, tail } = columns[col]!
    if (col > start && x + width + tail > room) {
      let from = col
      while (columns[from]!.compact && from - 1 > start) from--
      if (!columns[from]!.compact) {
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
  const crosses = (link: GraphLink) => band[depth(link.to)] !== band[depth(link.from)]
  const extra = new Set(flows.filter(link => !trunk.has(link.id)).map(link => placed.get(link.to)))
  const rowOf = (id: string) => band[depth(id)] + "/" + placed.get(id)
  const shelves = new Map<string, number>(), stacks = new Map<string, number>()
  const shelve = (link: GraphLink, key: string) => {
    const at = stacks.get(key) ?? 0
    shelves.set(link.id, at)
    stacks.set(key, at + 1)
  }
  for (const link of flows) if (link.label && (crosses(link) || !trunk.has(link.id))) shelve(link, crosses(link) ? "band/" + band[depth(link.to)] : "row/" + rowOf(link.to))
  for (const link of returns) shelve(link, "under/" + rowOf(link.from))
  const rowY = new Map<string, number>(), rowEnd = new Map<string, number>(), bandTop: number[] = []
  let down = top
  for (let index = 0; index <= (band.at(-1) ?? 0); index++) {
    if (index) down += bandGap - rowGap + Math.max(0, (stacks.get("band/" + index) ?? 0) - 1) * shelf
    bandTop[index] = down
    const members = order.filter(id => band[depth(id)] === index)
    for (const at of [...new Set(members.map(id => placed.get(id)!))].sort((a, b) => a - b)) {
      const key = index + "/" + at
      if (extra.has(at)) down += lane + (stacks.get("row/" + key) ?? 0) * shelf
      rowY.set(key, down)
      down += Math.max(...members.filter(id => placed.get(id) === at).map(id => sizes.get(id)!.height))
      rowEnd.set(key, down)
      down += rowGap + (stacks.get("under/" + key) ?? 0) * shelf
    }
  }

  const nodes: GraphNode[] = [], edges: GraphEdge[] = [], labels: GraphLabel[] = [], inserts: GraphInsert[] = []
  const spot = new Map<string, GraphNode>()
  const heading = (entry: GraphLink) => flows.find(link => link.from === entry.from) === entry
  for (const id of order) {
    const card = byId.get(id)!, link = flows.find(entry => entry.to === id && trunk.has(entry.id)), box = sizes.get(id)!
    const from = link && heading(link) ? forks.find(fork => fork.from === link.from) : undefined
    const node: GraphNode = {
      ...card, ...box, x: columnX[depth(id)]!, y: rowY.get(rowOf(id))! + (box.height > pillHeight ? 0 : port - pillHeight / 2), depth: placed.get(id)!,
      above: from?.label || link?.label || "", abovePress: from?.press ?? "", insert: link?.insert || from?.insert || "", insertLabel: link?.insertLabel || from?.insertLabel || "",
    }
    spot.set(id, node)
    nodes.push(node)
  }
  const far = (link: GraphLink, x: number, y: number): GraphLabel => ({ id: "label/" + link.id + "/far", text: link.label, press: "", reads: false, x: Math.round(x), y, width: measure(link.label) + 18, height: shelf })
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
    if (text) labels.push({ id: "label/" + id, text, press: fork!.press, reads: false, x: Math.round((right + reach - measure(text) - 18) / 2), y: y - 46, width: measure(text) + 18, height: 40 })
    if (fork?.insert) inserts.push({ id: fork.insert, label: fork.insertLabel, x: Math.round((right + reach) / 2), y })
    for (const link of leaving) {
      const target = spot.get(link.to)!, end = level(target), turn = target.x - (link.insert ? 62 : 24)
      const over = crosses(link), direct = trunk.has(link.id), shelfAt = shelves.get(link.id)
      const gutter = (over ? bandTop[band[depth(link.to)]!]! - bandGap / 2 : rowY.get(rowOf(link.to))! - 18) - (shelfAt ?? 0) * shelf
      const way: Point[] = direct && !over ? [[right, y], [bus, y], [bus, end], [target.x, end]]
        : [[right, y], [bus, y], [bus, gutter], [turn, gutter], [turn, end], [target.x, end]]
      edges.push({ id: link.id, from: id, to: link.to, tone: link.tone || node.tone, dashed: link.dashed, weight: link.weight, arrow: "", d: bend(end === y && direct && !over ? [[right, y], [target.x, end]] : way), startX: right, startY: y, endX: target.x, endY: end })
      if (link.insert) inserts.push({ id: link.insert, label: link.insertLabel, x: Math.round(((split && !over ? bus : over ? turn : right) + target.x) / 2), y: end })
      if (link.label) labels.push({
        id: "label/" + link.id, text: link.label, press: link.press, reads: true, width: measure(link.label) + 18, height: shelf,
        ...(shelfAt === undefined ? { x: Math.round((split ? bus : right) + 8), y: end - 32 } : { x: Math.round(Math.min(bus, turn) + 8), y: gutter - shelf }),
      })
      if (link.label && over && known.filter(entry => entry.to === link.to).length > 1 && Math.abs(bus - turn) > 2 * measure(link.label) + 80)
        labels.push(far(link, Math.max(bus, turn) - measure(link.label) - 26, gutter - shelf))
    }
  }
  for (const link of returns) {
    const node = spot.get(link.from)!, target = spot.get(link.to)!, at = shelves.get(link.id)!
    const right = node.x + node.width - 24 - (at % 4) * 12, under = rowEnd.get(rowOf(link.from))! + shelf + at * shelf + 2
    const over = rowOf(link.to) !== rowOf(link.from), head = target.y - 14
    const into = target.x + 24 + (returns.filter(entry => entry.to === link.to).indexOf(link) % 4) * 12, end = over ? target.y : target.y + target.height
    const way: Point[] = over ? [[right, node.y + node.height], [right, under], [10, under], [10, head], [into, head], [into, end]]
      : [[right, node.y + node.height], [right, under], [into, under], [into, end]]
    edges.push({ id: link.id, from: link.from, to: link.to, tone: link.tone || (link.back ? "amber" : node.tone), dashed: link.back || link.dashed, weight: link.weight, arrow: `M${into} ${end}l-5 ${over ? -9 : 9}h10Z`, d: bend(way), startX: right, startY: node.y + node.height, endX: into, endY: end })
    if (link.label) labels.push({ id: "label/" + link.id, text: link.label, press: link.press, reads: true, x: Math.round(right - measure(link.label) - 26), y: under - shelf, width: measure(link.label) + 18, height: shelf })
    if (link.label && !over && right - into > 2 * measure(link.label) + 80) labels.push(far(link, into + 8, under - shelf))
  }
  const across = Number.isFinite(room) ? room : 4 * (cardWidth + rowGap) + edge
  let left = edge, tall = 0
  for (const card of alone) {
    const box = sizes.get(card.id)!
    if (left > edge && left + box.width + edge > across) {
      left = edge
      down += tall + rowGap
      tall = 0
    }
    nodes.push({ ...card, ...box, x: left, y: down, depth: ++row, above: "", abovePress: "", insert: "", insertLabel: "" })
    left += box.width + rowGap
    tall = Math.max(tall, box.height)
  }
  const width = Math.max(...nodes.map(node => node.x + node.width), ...edges.map(line => line.startX + (line.arrow ? 0 : 80)), ...labels.map(label => label.x + label.width), 0) + edge
  const height = Math.max(...nodes.map(node => node.y + node.height), ...returns.map(link => rowEnd.get(rowOf(link.from))! + (shelves.get(link.id)! + 1) * shelf), 0) + edge
  return { width, height, dots: Array.from({ length: 90 }, (_, index) => `M10 ${10 + index * 20}H3000`).join(""), nodes, edges, labels, inserts }
}
