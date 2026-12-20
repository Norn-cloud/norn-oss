import { systemName, type OntologyType } from "./objects.ts"
import { fixedOptions, requirePresentation, type Limits } from "./cardinality.ts"
import { choice } from "./navigation.ts"
import { fieldMarking, projectObjectGovernance } from "./object-governance.ts"

const palette = ["violet", "emerald", "indigo", "amber", "rose", "sky", "gold"] as const
type Tone = typeof palette[number]

export type ExplorerTab = { id: "Relationships" | "Fields" | "Records" | "Lineage"; label: string; icon: "layers"; tone: "violet" }
export type ExplorerGrouping = { id: "Links" | "Source"; label: string; short: string; icon: "layers"; tone: "violet" }
export type ExplorerSelection = "owned_or_managed" | "connected_then_first" | "first"
export type ExplorerConfig = {
  modes: ["Object types","Map"] | ["Map","Object types"]
  tabs: ExplorerTab[]
  groupings: ExplorerGrouping[]
  palette: Tone[]
  families: { id: string; tone: Tone }[]
  selection: ExplorerSelection
  graph_limit: number
}

export const explorerDefaults: ExplorerConfig = {
  modes: ["Object types","Map"],
  tabs: [
    {id:"Relationships",label:"Relationships",icon:"layers",tone:"violet"},
    {id:"Fields",label:"Fields",icon:"layers",tone:"violet"},
    {id:"Records",label:"Records",icon:"layers",tone:"violet"},
    {id:"Lineage",label:"Mappings",icon:"layers",tone:"violet"},
  ],
  groupings: [
    {id:"Links",label:"By links",short:"Links",icon:"layers",tone:"violet"},
    {id:"Source",label:"By source",short:"Source",icon:"layers",tone:"violet"},
  ],
  palette:["violet","emerald","indigo","amber","rose","sky","gold"],
  families:[
    {id:"customer",tone:"violet"},{id:"customers",tone:"violet"},{id:"party",tone:"violet"},
    {id:"order",tone:"sky"},{id:"orders",tone:"sky"},{id:"orderline",tone:"sky"},
    {id:"delivery",tone:"indigo"},{id:"holding",tone:"emerald"},{id:"item",tone:"amber"},
    {id:"timeentry",tone:"emerald"},{id:"expense",tone:"amber"},
  ],
  selection:"owned_or_managed",
  graph_limit:200,
}
export type ObjectColors = {
  types?: Readonly<Record<string, Tone>>
  namespaces?: Readonly<Record<string, Tone>>
  families?: Readonly<Record<string, Tone>>
  palette?: readonly Tone[]
}

const defaults = Object.fromEntries(explorerDefaults.families.map(item => [item.id,item.tone])) as Record<string,Tone>

export function explorerColors(config: ExplorerConfig = explorerDefaults, colors: ObjectColors = {}): ObjectColors {
  return {
    ...colors,
    palette:config.palette,
    families:{...Object.fromEntries(config.families.map(item => [item.id,item.tone])),...colors.families},
  }
}
export function objectTone(id: string, colors: ObjectColors = {}): Tone {
  const name = id.slice(id.lastIndexOf(".") + 1).toLowerCase()
  const namespace = id.slice(0, Math.max(0, id.lastIndexOf(".")))
  const read = (rules: ObjectColors["types"], key: string) => {
    if (!rules || !Object.hasOwn(rules, key)) return
    const tone = rules[key]!
    if (!palette.includes(tone)) throw Error("Unknown object color")
    return tone
  }
  const colorsPalette = colors.palette ?? palette
  const override = read(colors.types,id) ?? read(colors.namespaces,namespace) ?? read(colors.families,name) ?? read(defaults,name)
  if (override) return override
  let hash = 0
  for (const c of name) hash = (Math.imul(hash, 31) + c.charCodeAt(0)) >>> 0
  return colorsPalette[hash % colorsPalette.length]!
}

function displayName(value:string) {
  return value.replace(/_/g," ").replace(/([a-z])([A-Z])/g,"$1 $2").replace(/^./, c => c.toUpperCase())
}

function predicate(label: string) {
  const field = label.replace(/_/g," ")
  switch (field.toLowerCase()) {
    case "owner": case "owned by": return "Owned by"
    case "manager": case "managed by": return "Managed by"
    case "custodian": return "In custody of"
    default: return field
  }
}

const symbols = new Map([
  ["core.Agent","person"],["core.AgentRole","people"],["core.EconomicEvent","activity"],
  ["core.Commitment","document"],["core.LedgerEffect","book"],["core.Resource","package"],
])

function typeIcon(type:OntologyType) {
  for (const facet of type.interfaces) if (symbols.has(facet)) return "symbol:" + symbols.get(facet)
  return type.incoming.length && !type.outgoing.length ? "symbol:bookmark" : "symbol:layers"
}

type DirectedLink = {icon:string; id:string; targetType:string; name:string; fieldCount:number; tone:Tone; label:string; statement:string}

function neighborhood(incoming:DirectedLink[], outgoing:DirectedLink[], limit:number) {
  const group = (links:DirectedLink[]) => {
    const groups = new Map<string,DirectedLink[]>()
    for (const edge of links) {
      const bucket = groups.get(edge.targetType)
      if (bucket) bucket.push(edge)
      else groups.set(edge.targetType,[edge])
    }
    return [...groups.values()]
  }
  const left = group(incoming), right = group(outgoing)
  const rows = Math.min(6,Math.max(left.length,right.length))
  const rowStep = 94
  const height = Math.max(196,rows * rowStep)
  const side = (groups:DirectedLink[][], inbound:boolean) => {
    const shown = groups.slice(0,rows)
    return shown.map((links,i) => {
      const target = links[0]!
      const y = height / 2 + (i - (shown.length - 1) / 2) * rowStep
      const center = height / 2 + (y - height / 2) * 0.42
      const d = inbound ? `M148 ${y} C200 ${y} 200 ${center} 252 ${center}`
        : `M428 ${center} C480 ${center} 480 ${y} 532 ${y}`
      const tip = inbound ? {x:252,y:center} : {x:532,y}
      return {id:target.targetType, label:target.name, icon:target.icon, tone:target.tone, fieldCount:target.fieldCount, y, d, labelY:(center + y) / 2,
        arrow:arrow(tip,{x:tip.x-1,y:tip.y}), title:links.map(link => link.statement).join(" · "),
        roles:links.slice(0,3).map(({id,label}) => ({id,label})), extra:Math.max(0,links.length-3)}
    })
  }
  const diagram = left.length + right.length + 1 <= limit
  return {height, diagram, incoming:diagram ? side(left,true) : [], outgoing:diagram ? side(right,false) : [],
    more:left.length > rows || right.length > rows || [...left,...right].some(group => group.length > 3)}
}

type Point = { x:number; y:number }
function arrow(tip: Point, from: Point) {
  const a = Math.atan2(tip.y-from.y, tip.x-from.x)
  const x = Math.cos(a), y = Math.sin(a)
  return `M${tip.x} ${tip.y} l${-10*x+5*y} ${-10*y-5*x} l${-10*y} ${10*x} Z`
}

const tone = (i: number, colors: readonly Tone[]) => colors[i % colors.length]!
const shortName = (id: string) => id.split(".").at(-1)!.replace(/([a-z])([A-Z])/g, "$1 $2")

type PageLinks = Pick<OntologyType, "id" | "outgoing">

const CARD = {w:164, h:62}
const STRIP = {w:160, h:48}
const PORT = CARD.w / 2
const ROW = 90
const SLOTS = [[454],[220,688],[136,454,772],[108,338,568,798]] as const

type Curve = {s:Point; c1:Point; c2:Point; e:Point}
type Card = {x:number; y:number; w:number; h:number; id:string}
type MapCard = {id:string; label:string; icon:string; tone:string; x:number; y:number
  fieldCount:number; linkCount:number; isolated:boolean; summary:string; outLabels:string[]}

const byId = (a:string, b:string) => a < b ? -1 : a > b ? 1 : 0
const r1 = (n:number) => Math.round(n * 10) / 10 || 0
const plural = (n:number, one:string, many:string) => `${n} ${n === 1 ? one : many}`

function at({s,c1,c2,e}:Curve, t:number): Point {
  const u = 1 - t
  return {x:u**3*s.x + 3*u*u*t*c1.x + 3*u*t*t*c2.x + t**3*e.x, y:u**3*s.y + 3*u*u*t*c1.y + 3*u*t*t*c2.y + t**3*e.y}
}

function svgPath({s,c1,c2,e}:Curve) {
  return `M${r1(s.x)} ${r1(s.y)} C${r1(c1.x)} ${r1(c1.y)} ${r1(c2.x)} ${r1(c2.y)} ${r1(e.x)} ${r1(e.y)}`
}

function head({s,c1,c2,e}:Curve) {
  const from = c2.x !== e.x || c2.y !== e.y ? c2 : c1.x !== e.x || c1.y !== e.y ? c1 : s
  const length = Math.hypot(e.x - from.x, e.y - from.y) || 1
  const ux = (e.x - from.x) / length, uy = (e.y - from.y) / length
  const bx = e.x - 9 * ux, by = e.y - 9 * uy
  return `M${r1(e.x)} ${r1(e.y)} L${r1(bx - 4.5 * uy)} ${r1(by + 4.5 * ux)} L${r1(bx + 4.5 * uy)} ${r1(by - 4.5 * ux)} Z`
}

function port(n:Point, dy:number, side:1 | -1): Point {
  return {x:n.x + side * Math.sqrt(PORT ** 2 - dy ** 2), y:n.y + dy}
}

function labelSpace(width:number, height:number) {
  const stride = Math.ceil(width / 4) + 2
  const cells = new Set<number>()
  const visit = (x:number, y:number, w:number, h:number, write:boolean) => {
    for (let i = Math.floor(x / 4); i <= Math.floor((x + w) / 4); i++)
      for (let j = Math.floor(y / 4); j <= Math.floor((y + h) / 4); j++) {
        if (write) cells.add(j * stride + i)
        else if (cells.has(j * stride + i)) return false
      }
    return true
  }
  return {
    reserve:(x:number, y:number, w:number, h:number) => visit(x, y, w, h, true),
    place(label:string, curve:Curve, near:(w:number) => Point[] = () => []) {
      const w = Math.min(118, 14 + Math.ceil(6.4 * label.length))
      for (const {x, y} of [...[0.5, 0.42, 0.58, 0.34, 0.66, 0.26, 0.74].map(t => at(curve, t)), ...near(w)]) {
        if (x - w / 2 < 4 || x + w / 2 > width - 4 || y < 15 || y > height - 15 || !visit(x - w / 2, y - 11, w, 22, false)) continue
        visit(x - w / 2, y - 11, w, 22, true)
        return {x:Math.round(x), y:Math.round(y)}
      }
      return {x:-1, y:-1}
    },
  }
}

function branches(ids: string[], links: readonly (readonly [string, string])[]) {
  const empty = () => new Map(ids.map(id => [id, new Set<string>()]))
  const succ = empty(), pred = empty(), near = empty()
  for (const [u, v] of links) {
    if (u === v || !succ.has(u) || !succ.has(v)) continue
    succ.get(u)!.add(v); pred.get(v)!.add(u)
    near.get(u)!.add(v); near.get(v)!.add(u)
  }
  const sorted = (set: Set<string>) => [...set].sort(byId)
  const seen = new Set<string>()
  const comps: string[][] = []
  for (const root of [...ids].sort(byId)) {
    if (seen.has(root)) continue
    const group = [root]
    seen.add(root)
    for (const id of group) for (const next of sorted(near.get(id)!)) if (!seen.has(next)) { seen.add(next); group.push(next) }
    comps.push(group.sort(byId))
  }
  comps.sort((a, b) => b.length - a.length || byId(a[0]!, b[0]!))
  return comps.map(comp => {
    const state = new Map<string, 1 | 2>()
    const back = new Set<string>()
    const post: string[] = []
    const starts = comp.slice().sort((a, b) => pred.get(a)!.size - pred.get(b)!.size || byId(a, b))
    for (const root of starts) {
      if (state.has(root)) continue
      state.set(root, 1)
      const stack = [{id:root, next:sorted(succ.get(root)!), i:0}]
      while (stack.length) {
        const top = stack.at(-1)!
        if (top.i < top.next.length) {
          const v = top.next[top.i++]!
          const mark = state.get(v)
          if (mark === 1) back.add(JSON.stringify([top.id, v]))
          else if (!mark) { state.set(v, 1); stack.push({id:v, next:sorted(succ.get(v)!), i:0}) }
        } else {
          state.set(top.id, 2)
          post.push(top.id)
          stack.pop()
        }
      }
    }
    const col = new Map(comp.map(id => [id, 0]))
    for (const u of post.reverse()) for (const v of succ.get(u)!)
      if (!back.has(JSON.stringify([u, v]))) col.set(v, Math.max(col.get(v)!, col.get(u)! + 1))
    const ahead = (u: string) => [...succ.get(u)!].filter(v => !back.has(JSON.stringify([u, v])))
    for (const u of comp) if (![...pred.get(u)!].some(p => !back.has(JSON.stringify([p, u]))) && ahead(u).length)
      col.set(u, Math.min(...ahead(u).map(v => col.get(v)!)) - 1)
    const cols: string[][] = []
    for (const id of comp) (cols[col.get(id)!] ??= []).push(id)
    for (let c = 0; c < cols.length; c++) cols[c] ??= []
    const centered = (layer: string[]) => new Map(layer.map((id, i) => [id, i - (layer.length - 1) / 2]))
    const sweep = (c: number, ref: string[] | undefined) => {
      if (!ref?.length) return
      const place = centered(ref), now = centered(cols[c]!)
      const bary = (id: string) => {
        const hits = [...near.get(id)!].filter(n => place.has(n)).map(n => place.get(n)!)
        return hits.length ? hits.reduce((a, b) => a + b, 0) / hits.length : now.get(id)!
      }
      cols[c] = cols[c]!.map(id => ({id, key:bary(id), was:now.get(id)!}))
        .sort((a, b) => a.key - b.key || a.was - b.was || byId(a.id, b.id)).map(n => n.id)
    }
    for (let pass = 0; pass < 4; pass++) {
      for (let c = 1; c < cols.length; c++) sweep(c, cols[c - 1])
      for (let c = cols.length - 2; c >= 0; c--) sweep(c, cols[c + 1])
    }
    return cols
  })
}

function columnX(c: number, cols: number) {
  return cols <= 4 ? SLOTS[cols - 1]![c]! : 18 + 230 * c + 115
}

type Route = {curve:Curve; kind:"forward" | "back" | "side" | "self"}

function candidates(a: Point, b: Point, rank: number, size: number, kind: Route["kind"], bySource: boolean): Curve[] {
  const step = Math.min(14, 28 / Math.max(1, size - 1))
  const dy = (rank - (size - 1) / 2) * step
  const swing = (side: 1 | -1) => [0, -56, 56, -104, 104, -150, 150].map(bow => {
    const s = port(a, dy, side), e = port(b, dy, side === 1 ? -1 : 1)
    const mx = (s.x + e.x) / 2
    return {s, c1:{x:mx, y:s.y + bow}, c2:{x:mx, y:e.y + bow}, e}
  })
  if (kind === "self") {
    const s = port(a, -31, 1), e = port(a, -16, 1), r = 30 + rank * 14
    return [{s, c1:{x:s.x, y:s.y - r}, c2:{x:a.x + PORT + r, y:e.y}, e}]
  }
  if (kind === "forward") return swing(1)
  if (kind === "side") return [1, -1].flatMap(side => [0, 1, 2].map(n => {
    const s = port(a, dy, side as 1 | -1), e = port(b, dy, side as 1 | -1)
    const out = (side === 1 ? Math.max(s.x, e.x) : Math.min(s.x, e.x)) + side * (36 + rank * 16 + n * 40)
    return {s, c1:{x:out, y:s.y}, c2:{x:out, y:e.y}, e}
  }))
  const arcs = [34, 70, 110].flatMap(h => [-1, 1].map(v => {
    const s = port(a, 31 * v, -1), e = port(b, 31 * v, 1)
    const y = (v < 0 ? Math.min(s.y, e.y) : Math.max(s.y, e.y)) + v * (h + rank * 14)
    return {s, c1:{x:s.x, y}, c2:{x:e.x, y}, e}
  }))
  return bySource ? [...swing(-1), ...arcs] : [...arcs, ...swing(-1)]
}

function route(a: Card, b: Card, rank: number, size: number, kind: Route["kind"], bySource: boolean,
  cards: Card[], width: number, height: number): Curve {
  let best: Curve | undefined, cost = Infinity
  for (const curve of candidates(a, b, rank, size, kind, bySource)) {
    let score = 0
    for (let n = 1; n < 32; n++) {
      const {x, y} = at(curve, n / 32)
      if (x < 2 || x > width - 2 || y < 2 || y > height - 2) score += 3
      else if (cards.some(c => c.id !== a.id && c.id !== b.id && Math.abs(x - c.x) <= c.w / 2 + 4 && Math.abs(y - c.y) <= c.h / 2 + 4)) score++
    }
    if (score < cost) { cost = score; best = curve }
    if (!score) break
  }
  return best!
}

function card(t: OntologyType, x: number, y: number, isolated: boolean, index: ReadonlyMap<string, OntologyType>, colors: ObjectColors): MapCard {
  const name = (id: string) => index.get(id)?.label ?? shortName(id)
  const fields = plural(t.fields.length, "field", "fields")
  const links = t.incoming.length + t.outgoing.length
  return {id:t.id, label:t.label, icon:typeIcon(t), tone:objectTone(t.id, colors), x, y,
    fieldCount:t.fields.length, linkCount:links, isolated,
    summary:links ? `${fields} · ${plural(links, "link", "links")}` : `${fields} · Unlinked`,
    outLabels:[...t.outgoing.map(e => `→ ${predicate(e.label)} → ${name(e.targetType)}`),
      ...t.incoming.map(e => `← ${predicate(e.label)} ← ${name(e.targetType)}`)].slice(0, 3)}
}

function layout(types: PageLinks[], index: ReadonlyMap<string, OntologyType>, bySource: boolean,
  start: number, colors: ObjectColors, palette: readonly Tone[]) {
  const members = types.map(({id}) => index.get(id)!).sort((a, b) => byId(a.id, b.id))
  const present = new Set(members.map(t => t.id))
  const links = types.flatMap(t => t.outgoing.filter(e => present.has(e.targetType)).map(e => [t.id, e.targetType] as const))
  const nodes = new Map<string, MapCard>()
  const islands: {id:string; label:string; tone:string; x:number; y:number; w:number; h:number; ids:string[]}[] = []
  let width = 908, bottom = 0
  if (bySource) {
    const groups = new Map<string, OntologyType[]>()
    for (const t of members) {
      const key = t.sourceDomain || "No mapped source"
      groups.set(key, [...groups.get(key) ?? [], t])
    }
    let y = 12
    for (const [i, [label, items]] of [...groups].sort(([a], [b]) => a.localeCompare(b)).entries()) {
      const w = width - 24, inner = w - 28
      const across = Math.max(1, Math.floor((inner + 24) / (CARD.w + 24)))
      const rows = Math.ceil(items.length / across), h = 44 + rows * 84 + 16
      const slot = inner / across
      for (const [j, t] of items.entries()) {
        const row = Math.floor(j / across), inRow = Math.min(across, items.length - row * across)
        nodes.set(t.id, card(t, Math.round(26 + (across - inRow) * slot / 2 + slot * (j % across + 0.5)), y + 44 + row * 84 + 31, false, index, colors))
      }
      islands.push({id:label, label, tone:tone(i, palette), x:12, y, w, h, ids:items.map(t => t.id)})
      y += h + 12
    }
    bottom = y - 12
  } else {
    const connected = members.filter(t => t.incoming.length || t.outgoing.length)
    const unlinked = members.filter(t => !t.incoming.length && !t.outgoing.length)
    const comps = branches(connected.map(t => t.id), links)
    const chains = comps.filter(c => c.flat().length > 1), single = comps.filter(c => c.flat().length === 1).map(c => c[0]![0]!)
    const cols = Math.max(1, ...chains.map(c => c.length))
    width = cols <= 4 ? 908 : cols * 230 + 36
    let y = 52
    const place = (id: string, x: number, cy: number) => nodes.set(id, card(index.get(id)!, x, cy, false, index, colors))
    for (const comp of chains) {
      const rows = Math.max(...comp.map(layer => layer.length))
      for (const [c, layer] of comp.entries()) for (const [p, id] of layer.entries())
        place(id, columnX(c, cols), y + 31 + ((rows - layer.length) / 2 + p) * ROW)
      y += rows * ROW - 28 + 32
    }
    const slots = cols <= 4 ? SLOTS[3] : Array.from({length:cols}, (_, c) => columnX(c, cols))
    for (const [j, id] of single.entries()) {
      const row = Math.floor(j / slots.length), inRow = Math.min(slots.length, single.length - row * slots.length)
      const lead = cols <= 4 ? (SLOTS[inRow - 1] ?? slots) : slots
      place(id, lead[j % slots.length]!, y + 31 + row * ROW)
    }
    if (single.length) y += Math.ceil(single.length / slots.length) * ROW - 28 + 32
    if (connected.length) {
      islands.push({id:"Connected", label:"Relationships", tone:"indigo", x:12, y:12, w:width - 24, h:y - 32 + 20 - 12, ids:connected.map(t => t.id)})
      bottom = y - 32 + 20
    }
    if (unlinked.length) {
      const top = connected.length ? bottom + 14 : 12, w = width - 24
      const across = Math.max(1, Math.floor((w - 28 + 12) / (STRIP.w + 12)))
      const rows = Math.ceil(unlinked.length / across), slot = (w - 28) / across
      for (const [j, t] of unlinked.entries())
        nodes.set(t.id, card(t, Math.round(26 + slot * (j % across + 0.5)), top + 44 + Math.floor(j / across) * 60 + 24, true, index, colors))
      islands.push({id:"Unlinked", label:"Unlinked types", tone:"neutral", x:12, y:top, w, h:44 + rows * 60 + 12, ids:unlinked.map(t => t.id)})
      bottom = top + 44 + rows * 60 + 12
    }
  }
  const height = bottom + 12
  const cards: Card[] = [...nodes.values()].map(n => ({id:n.id, x:n.x, y:n.y, ...(n.isolated ? STRIP : CARD)}))
  const box = new Map(cards.map(c => [c.id, c]))
  const groupsByPair = new Map<string, {start:string; end:string; id:string; label:string}[]>()
  for (const item of types) for (const edge of item.outgoing) {
    if (!nodes.has(edge.targetType)) continue
    const pair = JSON.stringify([item.id, edge.targetType].sort())
    groupsByPair.set(pair, [...groupsByPair.get(pair) ?? [], {start:item.id, end:edge.targetType, id:JSON.stringify([item.id, edge.id]), label:predicate(edge.label)}])
  }
  const kindOf = (a: Card, b: Card): Route["kind"] =>
    a === b ? "self" : Math.abs(b.x - a.x) < CARD.w + 20 ? "side" : b.x > a.x ? "forward" : "back"
  const routed = [...groupsByPair.values()].flatMap(bundle => {
    const kinds = bundle.map(e => kindOf(box.get(e.start)!, box.get(e.end)!))
    return bundle.map((edge, i) => {
      const a = box.get(edge.start)!, b = box.get(edge.end)!
      const peers = kinds.filter(k => k === kinds[i]).length, rank = kinds.slice(0, i).filter(k => k === kinds[i]).length
      return {edge, curve:route(a, b, rank, peers, kinds[i]!, bySource, cards, width, height)}
    })
  })
  const labels = labelSpace(width, height)
  for (const z of islands) labels.reserve(z.x + 8, z.y + 6, Math.min(z.w - 16, 220), 28)
  for (const c of cards) labels.reserve(c.x - c.w / 2 - 2, c.y - c.h / 2 - 2, c.w + 4, c.h + 4)
  const paths = routed.map(({edge, curve}) => {
    const a = box.get(edge.start)!
    const spot = labels.place(edge.label, curve, w => edge.start !== edge.end ? [] : [
      {x:curve.c2.x + 6 + w / 2, y:curve.c1.y + 4}, {x:a.x + PORT + 8 + w / 2, y:a.y - 44}, {x:a.x, y:curve.c1.y - 4}])
    return {...edge, d:svgPath(curve), arrow:head(curve), x:spot.x, y:spot.y, endX:spot.x, endY:spot.y,
      sx:r1(curve.s.x), sy:r1(curve.s.y), ex:r1(curve.e.x), ey:r1(curve.e.y)}
  })
  return {id:String(start), start, width, height, islands, nodes:[...nodes.values()], paths}
}

function mapPages(included: OntologyType[], limit: number) {
  const types = included.slice().sort((a,b) => a.id < b.id ? -1 : a.id > b.id ? 1 : 0)
  if (types.length <= limit) return { pages: types.length ? [types] : [], connections: [] }
  const byId = new Map(types.map(t => [t.id,t]))
  const neighbors = new Map(types.map(t => [t.id,new Set<string>()]))
  for (const t of types) for (const link of t.outgoing) {
    if (!byId.has(link.targetType)) continue
    neighbors.get(t.id)!.add(link.targetType)
    neighbors.get(link.targetType)!.add(t.id)
  }
  const seen = new Set<string>()
  const groups: OntologyType[][] = []
  for (const root of types) {
    if (seen.has(root.id)) continue
    const group = [root]
    seen.add(root.id)
    for (const t of group) for (const id of [...neighbors.get(t.id)!].sort()) {
      if (seen.has(id)) continue
      seen.add(id)
      group.push(byId.get(id)!)
    }
    groups.push(group)
  }
  const order = groups.sort((a,b) => b.length - a.length).flat()
  const pages: OntologyType[][] = []
  for (let i=0; i<order.length; i+=limit) pages.push(order.slice(i,i+limit))
  const connections: PageLinks[][] = []
  if (limit === 1) return { pages, connections }
  const owner = new Map(order.map((t,i) => [t.id, Math.floor(i / limit)]))
  const batch = new Map<string, OntologyType["outgoing"]>()
  function flush() {
    if (batch.size) connections.push(Array.from(batch, ([id,outgoing]) => ({id,outgoing})))
    batch.clear()
  }
  const pairs = new Map<string,{id:string; link:OntologyType["outgoing"][number]}[]>()
  for (const t of order) for (const link of t.outgoing) {
    if (owner.get(t.id) === owner.get(link.targetType)) continue
    const key = JSON.stringify([t.id,link.targetType].sort())
    const edges = pairs.get(key) ?? []
    edges.push({id:t.id, link})
    pairs.set(key,edges)
  }
  for (const edges of pairs.values()) {
    const {id,link:{targetType}} = edges[0]!
    if (batch.size + Number(!batch.has(id)) + Number(!batch.has(targetType)) > limit) flush()
    if (!batch.has(id)) batch.set(id,[])
    if (!batch.has(targetType)) batch.set(targetType,[])
    for (const edge of edges) batch.get(edge.id)!.push(edge.link)
  }
  flush()
  return { pages, connections }
}

function visibleTypes(types: OntologyType[]) {
  const ids = new Set(types.map(t => t.id))
  if (ids.size !== types.length) throw Error("Duplicate ontology type")
  const visible = (edges: OntologyType["outgoing"]) => {
    const shown = edges.filter(e => ids.has(e.targetType))
    if (new Set(shown.map(e => e.id)).size !== shown.length) throw Error("Duplicate ontology relationship")
    return shown
  }
  return types.map(t => ({...t,incoming:visible(t.incoming),outgoing:visible(t.outgoing)}))
}

export function exploreOntology(source: OntologyType[], limits: Limits, colors: ObjectColors = {}, config: ExplorerConfig = explorerDefaults) {
  requirePresentation({kind:"collection"}, "graph", limits)
  if (!Number.isSafeInteger(limits.graph) || limits.graph < 1 || limits.graph > 200 ||
      !Number.isSafeInteger(config.graph_limit) || config.graph_limit < 1 || config.graph_limit > 200) throw Error("Invalid graph window")
  const graphLimit = Math.min(limits.graph,config.graph_limit)
  const activeColors = explorerColors(config,colors)
  const types = visibleTypes(source)
  const index = new Map(types.map(t => [t.id,{...t,icon:typeIcon(t)}]))
  const items = types.map(t => {
    const related = (target: string) => index.get(target)?.label ?? shortName(target)
    const links = (edges: OntologyType["incoming"], incoming:boolean) => {
      return edges.map(edge => {
        const name = related(edge.targetType)
        const label = predicate(edge.label)
        return {...edge, label, name, icon:index.get(edge.targetType)!.icon, fieldCount:index.get(edge.targetType)!.fields.length, property:edge.label, tone:objectTone(edge.targetType,activeColors),
          statement:incoming ? `${name} → ${label} → ${t.label}` : `${t.label} → ${label} → ${name}`}
      })
    }
    const incoming = links(t.incoming,true), outgoing = links(t.outgoing,false)
    const counts = new Map<string,number>()
    for (const m of t.mappings) if (!m.gap) counts.set(m.to,(counts.get(m.to) ?? 0) + 1)
    const fields = t.fields.map(field => {
      const mark = fieldMarking(field.id, field.type)
      return {...field, mapped:counts.get(t.id + "." + field.id) ?? 0, label:displayName(field.label),
        kind:displayName(field.type.split(".").at(-1) || field.type), marking:mark.label, markingTone:mark.tone}
    })
    const origins = new Map<string,{id:string; system:string; source:string; count:number}>()
    const mappingOrder = new Map([...t.mappings].sort((a,b) => a.to.localeCompare(b.to)).map((m,i) => [m.id,i]))
    const fieldIndex = new Map(fields.map(field => [field.id,field]))
    const tones = new Map<string,Tone>()
    const mappings = t.mappings.map((m,position) => {
      const field = m.to.startsWith(t.id + ".") ? m.to.slice(t.id.length + 1) : m.to
      const target = fieldIndex.get(field)
      if (!tones.has(m.to)) tones.set(m.to,tone(tones.size,config.palette))
      const system = systemName(m.system ?? "")
      const origin = JSON.stringify([m.system ?? "",m.source])
      const dataset = origins.get(origin) ?? {id:origin,system,source:m.source,count:0}
      dataset.count++
      origins.set(origin,dataset)
      return {...m, system, origin, gap:m.gap === true, position, target:target?.label ?? displayName(field), kind:target?.kind ?? "",
        rank:mappingOrder.get(m.id)!, tone:tones.get(m.to)!}
    })
    const summary = t.description.split(/(?<=[.!?])\s+|\n/u,1)[0] ?? ""
    return {...t, fields, summary, mappings, mappingLimit:Math.min(6,limits.preview),
      icon:index.get(t.id)!.icon, sourceCount:origins.size,
      datasets:[...origins.values()].slice(0,Math.min(2,limits.preview)), owner:t.owner && index.has(t.owner) ? related(t.owner) : "", manager:t.manager && index.has(t.manager) ? related(t.manager) : "",
      tone:objectTone(t.id,activeColors), incoming, outgoing,
      neighborhood:neighborhood(incoming,outgoing,graphLimit),
      governance:projectObjectGovernance({id:t.id,label:t.label,description:t.description,fields,
        incomingCount:incoming.length,outgoingCount:outgoing.length,mappingCount:mappings.length,interfaces:t.interfaces}),
      previewFields:fields.slice(0,limits.preview),
      search:[t.id, t.label, t.sourceDomain, ...t.interfaces, ...fields.flatMap(f => [f.label,f.id]), ...incoming.flatMap(e => [e.name,e.label]), ...outgoing.flatMap(e => [e.name,e.label])].join(" ").toLowerCase(),
      neighbors:[t.id, ...incoming.map(e=>e.targetType), ...outgoing.map(e=>e.targetType)]}
  })
  const initial = (config.selection === "owned_or_managed" ? items.find(t => t.owner || t.manager) : undefined) ??
    (config.selection === "first" ? undefined : items.find(t => t.incoming.length && t.outgoing.length)) ?? items[0]
  const { pages, connections } = mapPages(types, graphLimit)
  const grouped = (id: "Links" | "Source") => {
    const project = (page: PageLinks[], i: number) => layout(page, index, id === "Source", i * graphLimit, activeColors, config.palette)
    return { id, windows: pages.map(project), connections: connections.map((page, i) => project(page, pages.length + i)) }
  }
  const mode = (label: ExplorerConfig["modes"][number]) => choice(label,"layers","violet",label,label === "Map" ? "Map" : "Types")
  return {modes:fixedOptions(limits,mode(config.modes[0]),mode(config.modes[1])),initial:initial?.id ?? "", items, layouts:[grouped("Links"),grouped("Source")],
    tabs:fixedOptions(limits, ...(config.tabs.map(item => choice(item.label,item.icon,item.tone,item.label,item.id)) as [ReturnType<typeof choice>,ReturnType<typeof choice>,ReturnType<typeof choice>,ReturnType<typeof choice>])),
    groupings:fixedOptions(limits, ...(config.groupings.map(item => choice(item.label,item.icon,item.tone,item.short,item.id)) as [ReturnType<typeof choice>,ReturnType<typeof choice>]))}
}
