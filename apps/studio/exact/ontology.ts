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

function labelSpace(height:number) {
  const cells = new Set<number>()
  const occupied = new Map<number, Set<string>>()
  function box(x:number,y:number,w:number,h:number,write:boolean,ends?:string[]) {
    for(let i=Math.floor(x/8);i<=Math.floor((x+w)/8);i++) {
      for(let j=Math.floor(y/8);j<=Math.floor((y+h)/8);j++) {
        const id = j*128+i
        if(!write) {
          if(cells.has(id) || ends?.some(type => occupied.get(id)?.has(type))) return false
        } else if(ends) {
          const seen = occupied.get(id) ?? new Set<string>()
          for(const type of ends) seen.add(type)
          occupied.set(id,seen)
        } else cells.add(id)
      }
    }
    return true
  }
  return {
    reserve:(x:number,y:number,w:number,h:number) => box(x,y,w,h,true),
    cost(point:(t:number)=>Point, length:number) {
      let cost = 0
      const steps = Math.min(64,Math.ceil(length/16))
      for(let n=1;n<steps;n++) {
        const {x,y} = point(n/steps)
        if(x<8 || x>900 || y<8 || y>height-8) cost+=20
        else if(!box(x,y,1,1,false)) cost++
      }
      return cost
    },
    place(label:string, point:(t:number)=>Point,ends:string[]) {
      const w = Math.min(132, 16 + 7*label.length)
      for (const t of [0.5,0.42,0.58,0.33,0.67,0.25,0.75,0.17,0.83]) {
        const {x,y} = point(t)
        if(x < w/2 || x > 908-w/2 || y < 14 || y > height-14 || !box(x-w/2,y-12,w,24,false,ends)) continue
        box(x-w/2,y-12,w,24,true,ends)
        return {x:Math.round(x), y:Math.round(y)}
      }
      return {x:-1,y:-1}
    }
  }
}

function route(a: Point, b: Point, bend: number) {
  if (a === b) {
    const start = {x:a.x-16, y:a.y-Math.sqrt(21**2-16**2)}
    const tip = {x:a.x+16, y:start.y}
    const y = a.y-72-Math.abs(bend)
    return {d:`M${start.x} ${start.y} C${a.x-76} ${y} ${a.x+76} ${y} ${tip.x} ${tip.y}`,
      arrow:arrow(tip, {x:a.x+76,y}), point:() => ({x:a.x,y:y+14})}
  }
  const length = Math.hypot(b.x-a.x,b.y-a.y)
  const c = {x:(a.x+b.x)/2-bend*(b.y-a.y)/length, y:(a.y+b.y)/2+bend*(b.x-a.x)/length}
  const rim = (p:Point) => {
    const scale = 21 / Math.hypot(c.x-p.x,c.y-p.y)
    return {x:p.x + (c.x-p.x)*scale, y:p.y + (c.y-p.y)*scale}
  }
  const start = rim(a), end = rim(b)
  return {d:`M${start.x} ${start.y} Q${c.x} ${c.y} ${end.x} ${end.y}`, arrow:arrow(end,c),
    point:(t:number) => ({
      x:(1-t)**2*start.x + 2*t*(1-t)*c.x + t*t*end.x,
      y:(1-t)**2*start.y + 2*t*(1-t)*c.y + t*t*end.y,
    })}
}

const role = (t: OntologyType) => t.incoming.length
  ? t.outgoing.length ? "Connected" : "Referenced"
  : t.outgoing.length ? "Origins" : "Independent"
const roles = ["Connected", "Referenced", "Origins", "Independent"]
const tone = (i: number, colors: readonly Tone[]) => colors[i % colors.length]!
const shortName = (id: string) => id.split(".").at(-1)!.replace(/([a-z])([A-Z])/g, "$1 $2")

type PageLinks = Pick<OntologyType, "id" | "outgoing">

function layout(types: PageLinks[], index: ReadonlyMap<string, OntologyType>, bySource: boolean,
  start: number, colors: ObjectColors, palette: readonly Tone[]) {
  const members = new Map<string, OntologyType[]>()
  for (const {id} of types) {
    const t = index.get(id)!
    const group = bySource ? t.sourceDomain || "No mapped source" : role(t)
    const bucket = members.get(group) ?? []
    bucket.push(t)
    members.set(group, bucket)
  }
  const groups = [...members].sort(([a],[b]) => bySource ? a.localeCompare(b) : roles.indexOf(a) - roles.indexOf(b))
  const nodes = new Map<string, {x:number; y:number; label:string; id:string; icon:string; tone:string}>()
  let bottom = 0, top = 0
  const islands = groups.map(([label, items], i) => {
    const x = i % 2 * 454 + 12
    if (i % 2 === 0) top = bottom + 12
    const y = top
    const color = tone(bySource ? i : roles.indexOf(label),palette)
    const across = Math.min(3, items.length)
    const rows = Math.ceil(items.length / across)
    const h = Math.max(248, rows * 100 + 48)
    bottom = Math.max(bottom, y + h)
    for (const [j, item] of items.entries()) {
      const row = Math.floor(j / across)
      const cols = Math.min(across, items.length - row * across)
      nodes.set(item.id, {id:item.id, label:item.label, icon:typeIcon(item), tone:objectTone(item.id, colors),
        x:x + Math.round(426 * (j % across + 0.5) / cols),
        y:y + 34 + Math.round((h - 48) * (row + 0.5) / rows) + (rows === 1 && cols > 1 ? j % 2 ? 46 : -22 : 0)})
    }
    return {id:label, label, tone:color, x, y, h, ids:items.map(item => item.id)}
  })
  const groupsByPair = new Map<string,{start:string; end:string; id:string; label:string}[]>()
  for (const item of types) {
    for (const edge of item.outgoing) {
      if (!nodes.has(edge.targetType)) continue
      const pair = JSON.stringify([item.id,edge.targetType].sort())
      const bundle = groupsByPair.get(pair) ?? []
      bundle.push({start:item.id, end:edge.targetType, id:JSON.stringify([item.id,edge.id]), label:predicate(edge.label)})
      groupsByPair.set(pair,bundle)
    }
  }
  const labels = labelSpace(bottom + 12)
  for(const z of islands) labels.reserve(z.x+10,z.y+8,Math.min(390,z.label.length*9+55),32)
  for(const n of nodes.values()) {
    labels.reserve(n.x-24,n.y-24,48,48)
    const w = Math.min(140,18+8*n.label.length)
    labels.reserve(n.x-w/2,n.y+24,w,n.label.length>16?44:26)
  }
  const paths = [...groupsByPair.values()].flatMap(bundle => {
    const first = bundle[0]!
    const a = nodes.get(first.start)!, b = nodes.get(first.end)!
    const length = Math.hypot(a.x-b.x,a.y-b.y)
    const lane = Math.min(78, length*0.52, 200 / Math.max(1,bundle.length-1))
    let bend = 0, best = Infinity
    if(a !== b) {
      for(const candidate of [0,-65,65,-135,135,-210,210,-278,278]) {
        let cost = 0
        for(let i=0;i<bundle.length;i++) {
          const arc = route(a,b,candidate+(i-(bundle.length-1)/2)*lane)
          cost += labels.cost(arc.point,length)
        }
        if(cost < best) { best=cost; bend=candidate }
        if(!cost) break
      }
    }
    return bundle.map((edge,i) => {
      const curve = a === b ? i*Math.min(22,56/bundle.length) : bend + (i-(bundle.length-1)/2)*lane
      const {d,arrow,point} = edge.start === a.id ? route(a,b,curve) : route(b,a,-curve)
      const startLabel = labels.place(edge.label,point,[edge.start])
      const endLabel = a === b ? startLabel : labels.place(edge.label,point,[edge.end])
      return {...edge,d,arrow,x:startLabel.x,y:startLabel.y,endX:endLabel.x,endY:endLabel.y}
    })
  })
  return {id:String(start), start, height:bottom + 12, islands, nodes:[...nodes.values()], paths}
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
