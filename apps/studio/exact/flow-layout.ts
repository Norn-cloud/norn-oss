import type { FlowEdge } from "./flow-graph.ts"

export type FlowBox = { id: string; width: number; height: number }
export type FlowStep = FlowBox & { from: string; to: string; label: string; active: boolean }
export type FlowPlacement = { places: Map<string,{ x:number; y:number }>; edges: FlowEdge[]; width: number; bottom: number }

type Slot = { id: string; width: number; height: number; x: number; step: number }
type Link = { step: number; upper: Slot; lower: Slot; stage: Slot; leaving: boolean; label: string; row: number }

const margin = 28, spacing = 28, lane = 20, track = 14, elbow = 10, labelRoom = 56, arrowRoom = 24, stem = 16

function ranks(stages: readonly string[], steps: readonly FlowStep[]) {
  const backward = new Set<number>(), open = new Set<string>(), order: string[] = []
  const seen = new Set<string>()
  const visit = (stage: string) => {
    seen.add(stage)
    open.add(stage)
    for (const [index,step] of steps.entries()) {
      if (step.from !== stage || step.to === stage) continue
      if (open.has(step.to)) backward.add(index)
      else if (!seen.has(step.to)) visit(step.to)
    }
    open.delete(stage)
    order.unshift(stage)
  }
  for (const stage of stages) if (!seen.has(stage)) visit(stage)
  const rank = new Map(stages.map(stage => [stage,0]))
  for (const stage of order) for (const [index,step] of steps.entries())
    if (step.from === stage && step.to !== stage && !backward.has(index)) rank.set(step.to,Math.max(rank.get(step.to)!,rank.get(stage)!+1))
  return { rank, backward }
}

function crossings(links: readonly Link[], at: (slot: Slot) => number) {
  let count = 0
  for (const [index,a] of links.entries()) for (const b of links.slice(index+1)) {
    if (a.row !== b.row) continue
    if ((at(a.upper)-at(b.upper))*(at(a.lower)-at(b.lower)) < 0) count++
  }
  return count
}

function arrange(rows: Slot[][], links: readonly Link[]) {
  const index = new Map<Slot,number>()
  const number = () => { for (const row of rows) for (const [at,slot] of row.entries()) index.set(slot,at) }
  const at = (slot: Slot) => index.get(slot)!
  number()
  let best = rows.map(row => [...row]), fewest = crossings(links,at)
  let seed = 11
  for (let pass = 0; pass < 160 && fewest > 0; pass++) {
    const down = pass%2 === 0
    if (pass && pass%8 === 0) {
      for (const row of rows) for (let at = row.length-1; at > 0; at--) {
        seed = seed*48271%2147483647
        const other = seed%(at+1), held = row[at]!
        row[at] = row[other]!; row[other] = held
      }
      number()
    }
    for (let offset = 1; offset < rows.length; offset++) {
      const row = rows[down ? offset : rows.length-1-offset]!
      const pull = new Map(row.map(slot => {
        const near = links.flatMap(link => down ? link.lower === slot ? [at(link.upper)] : [] : link.upper === slot ? [at(link.lower)] : [])
        return [slot,near.length ? near.reduce((sum,value) => sum+value,0)/near.length : at(slot)]
      }))
      row.sort((a,b) => pull.get(a)!-pull.get(b)! || at(a)-at(b))
      number()
    }
    const count = crossings(links,at)
    if (count < fewest) { fewest = count; best = rows.map(row => [...row]) }
  }
  for (const [at,row] of best.entries()) rows[at] = row
}

function settle(row: Slot[], wanted: readonly number[]) {
  let offset = 0
  const offsets = row.map((slot,index) => {
    const before = row[index-1]
    if (before) offset += (before.width+slot.width)/2+spacing
    return offset
  })
  const groups: { sum:number; weight:number; count:number }[] = []
  for (const [index,slot] of row.entries()) {
    const weight = slot.width > lane ? 1 : 3
    groups.push({sum:(wanted[index]!-offsets[index]!)*weight,weight,count:1})
    while (groups.length > 1 && groups.at(-2)!.sum/groups.at(-2)!.weight > groups.at(-1)!.sum/groups.at(-1)!.weight) {
      const last = groups.pop()!, held = groups.at(-1)!
      held.sum += last.sum; held.weight += last.weight; held.count += last.count
    }
  }
  let index = 0
  for (const group of groups) for (let each = 0; each < group.count; each++, index++) row[index]!.x = group.sum/group.weight+offsets[index]!
}

function align(rows: Slot[][], links: readonly Link[]) {
  for (const row of rows) settle(row,row.map(() => 0))
  for (let pass = 0; pass < 24; pass++) {
    const down = pass%2 === 1
    for (let offset = 0; offset < rows.length; offset++) {
      const row = rows[down ? offset : rows.length-1-offset]!
      settle(row,row.map(slot => {
        const near = links.flatMap(link => link.lower === slot ? [link.upper.x] : link.upper === slot ? [link.lower.x] : [])
        return near.length ? near.reduce((sum,value) => sum+value,0)/near.length : slot.x
      }))
    }
  }
  for (const slot of rows.flat()) slot.x = Math.round(slot.x)
  const straighten = (row: Slot[], upward: boolean) => {
    for (const [at,slot] of row.entries()) {
      if (upward && slot.width > lane) continue
      const near = links.flatMap(link => (upward ? link.upper : link.lower) === slot ? [upward ? link.lower.x : link.upper.x] : []), target = near[0]
      if (target === undefined || near.some(x => x !== target) || (!upward && Math.abs(target-slot.x) > slot.width/2)) continue
      if ([row[at-1],row[at+1]].every((beside,after) => !beside || (after ? beside.x-target : target-beside.x) >= (beside.width+slot.width)/2+spacing)) slot.x = target
    }
  }
  for (const row of rows.slice(1)) straighten(row,false)
  for (const row of rows.slice(0,-1).reverse()) straighten(row,true)
}

type Wire = { link: Link; top: number; foot: number; track: number }

function wires(links: readonly Link[]): { wires: Wire[]; tracks: number } {
  const ports = new Map<string,number>()
  const key = (link: Link) => `${link.stage.id}/${link.leaving}`
  for (const link of links) {
    const same = links.filter(other => other.stage === link.stage)
    const both = same.some(other => other.leaving) && same.some(other => !other.leaving)
    if (!both) { ports.set(key(link),0); continue }
    const middle = (leaving: boolean) => {
      const ends = same.filter(other => other.leaving === leaving).map(other => other.stage === other.upper ? other.lower.x : other.upper.x)
      return ends.reduce((sum,value) => sum+value,0)/ends.length
    }
    const left = middle(link.leaving)-middle(!link.leaving) || (link.leaving ? -1 : 1)
    ports.set(key(link),left < 0 ? -18 : 18)
  }
  const pairs = (link: Link) => links.filter(other => other.upper === link.upper && other.lower === link.lower)
  const drawn: Wire[] = links.map(link => {
    const twin = pairs(link).length > 1, port = ports.get(key(link))!*(twin ? 3.5 : 1)
    const top = link.upper.x+(link.stage === link.upper || twin ? port : 0), foot = link.lower.x+(link.stage === link.lower || twin ? port : 0)
    const card = link.stage === link.upper ? link.lower : link.upper, straight = card.width > lane && Math.abs(top-foot) <= elbow*2.4
    const at = link.stage === link.upper ? top : foot
    return straight ? {link,track:0,top:at,foot:at} : {link,track:0,top,foot}
  })
  const groups = [...new Set(drawn.filter(wire => wire.top !== wire.foot).map(wire => key(wire.link)))].map(id => {
    const members = drawn.filter(wire => key(wire.link) === id && wire.top !== wire.foot), ends = members.flatMap(wire => [wire.top,wire.foot])
    return {members,left:Math.min(...ends),right:Math.max(...ends)}
  })
  const inside = (value: number, group: { left:number; right:number }) => value >= group.left-elbow && value <= group.right+elbow
  const cost = (above: typeof groups[number], below: typeof groups[number]) =>
    new Set(above.members.map(wire => wire.foot).filter(x => inside(x,below))).size+new Set(below.members.map(wire => wire.top).filter(x => inside(x,above))).size
  for (let pass = 0; pass < groups.length; pass++) for (let at = 1; at < groups.length; at++)
    if (cost(groups[at-1]!,groups[at]!) > cost(groups[at]!,groups[at-1]!)) [groups[at-1],groups[at]] = [groups[at]!,groups[at-1]!]
  let tracks = 0
  for (const [at,group] of groups.entries()) {
    const level = Math.max(-1,...groups.slice(0,at).filter(other => other.left-elbow <= group.right && group.left-elbow <= other.right).map(other => other.members[0]!.track))+1
    for (const wire of group.members) wire.track = level
    tracks = Math.max(tracks,level+1)
  }
  return {wires:drawn,tracks}
}

const bend = (points: { x:number; y:number }[]) => points.reduce((path,point,at) => {
  const before = points[at-1], after = points[at+1]
  if (!before) return `M${point.x} ${point.y}`
  if (!after) return `${path} L${point.x} ${point.y}`
  const into = Math.hypot(point.x-before.x,point.y-before.y), out = Math.hypot(after.x-point.x,after.y-point.y)
  const radius = Math.min(elbow,into/2,out/2)
  if (!radius || (before.x === point.x && point.x === after.x)) return path
  const start = {x:point.x-(point.x-before.x)/into*radius,y:point.y-(point.y-before.y)/into*radius}
  const end = {x:point.x+(after.x-point.x)/out*radius,y:point.y+(after.y-point.y)/out*radius}
  return `${path} L${start.x} ${start.y} Q${point.x} ${point.y} ${end.x} ${end.y}`
},"")

export function layoutFlow(stages: readonly FlowBox[], steps: readonly FlowStep[]): FlowPlacement {
  const { rank, backward } = ranks(stages.map(stage => stage.id),steps)
  const depth = Math.max(0,...rank.values())
  const looped = steps.some(step => step.from === step.to && rank.get(step.from) === depth)
  const rows: Slot[][] = Array.from({length:depth*2+1+Number(looped)},() => [])
  const slots = new Map<string,Slot>()
  for (const stage of stages) {
    const slot = {...stage,x:0,step:-1}
    slots.set(stage.id,slot)
    rows[rank.get(stage.id)!*2]!.push(slot)
  }
  const links: Link[] = []
  for (const [index,step] of steps.entries()) {
    const back = backward.has(index), source = slots.get(step.from)!, target = slots.get(step.to)!
    const card: Slot = {id:step.id,width:step.width,height:step.height,x:0,step:index}
    slots.set(step.id,card)
    const from = rank.get(step.from)!*2, to = rank.get(step.to)!*2
    const row = back ? from-1 : from+1
    rows[row]!.push(card)
    links.push({step:index,label:step.label,leaving:true,stage:source,row:back ? row : from,upper:back ? card : source,lower:back ? source : card})
    if (step.from === step.to) {
      links.push({step:index,label:"",leaving:false,stage:target,row:from,upper:target,lower:card})
      continue
    }
    let last = card
    const direction = back ? -1 : 1
    for (let at = row+direction; at !== to+direction; at += direction) {
      const next: Slot = at === to ? target : {id:`${step.id}/${at}`,width:lane,height:0,x:0,step:index}
      if (next !== target) rows[at]!.push(next)
      links.push({step:index,label:"",leaving:false,stage:next,row:back ? at : at-1,upper:back ? next : last,lower:back ? last : next})
      last = next
    }
  }
  arrange(rows,links)
  align(rows,links)
  const left = Math.min(...rows.flat().map(slot => slot.x-slot.width/2))
  for (const slot of rows.flat()) slot.x += margin-left
  const width = Math.max(...rows.flat().map(slot => slot.x+slot.width/2))+margin
  const places = new Map<string,{ x:number; y:number }>()
  const foot = new Map<Slot,number>()
  const routes = steps.map(() => ({away:[] as { x:number; y:number }[],onward:[] as { x:number; y:number }[],labelX:0,labelY:0}))
  let y = margin
  for (const [index,row] of rows.entries()) {
    const height = Math.max(0,...row.map(slot => slot.height)), below = links.filter(link => link.row === index)
    for (const slot of row) {
      const passing = slot.step >= 0 && slot.width === lane
      foot.set(slot,y+(passing ? height : slot.height))
      if (!passing) places.set(slot.id,{x:slot.x-slot.width/2,y})
    }
    const drawn = wires(below)
    const labelAbove = below.some(link => link.label && link.leaving && link.lower !== link.stage)
    const labelBelow = below.some(link => link.label && link.leaving && link.upper !== link.stage)
    const arrowUp = below.some(link => !link.leaving && link.upper === link.stage)
    const busTop = y+height+Math.max(stem,labelBelow ? labelRoom : 0,arrowUp ? arrowRoom : 0)
    const bottom = busTop+Math.max(0,drawn.tracks-1)*track+Math.max(arrowRoom,labelAbove ? labelRoom : 0)
    for (const wire of drawn.wires) {
      const { link } = wire, bus = busTop+wire.track*track
      const line = [{x:wire.top,y:foot.get(link.upper)!},...(wire.top === wire.foot ? [] : [{x:wire.top,y:bus},{x:wire.foot,y:bus}]),{x:wire.foot,y:bottom}]
      const route = routes[link.step]!, up = link.leaving ? link.upper !== link.stage : link.upper === link.stage
      const path = link.leaving ? route.away : route.onward
      if (up) path.unshift(...line.reverse())
      else path.push(...line)
      if (link.leaving && link.label) {
        route.labelX = up ? wire.top : wire.foot
        route.labelY = up ? foot.get(link.upper)!+20 : bottom-46
      }
    }
    y = below.length || index < rows.length-1 ? bottom : y+height
  }
  const edges = steps.flatMap((step,index) => {
    const route = routes[index]!
    return ([["from",route.away],["to",route.onward]] as const).map(([part,line]): FlowEdge => {
      const first = line[0]!, last = line.at(-1)!, before = line.at(-2)!, sign = Math.sign(last.y-before.y) || 1
      const tip = last.y-sign*2, labelled = part === "from" && step.label !== ""
      return {id:`${step.id}/${part}`,tone:"neutral",active:step.active,d:bend([...line.slice(0,-1),{x:last.x,y:last.y-sign*9}]),
        arrow:`M${last.x} ${tip} L${last.x-4.5} ${tip-sign*9} L${last.x+4.5} ${tip-sign*9} Z`,
        label:labelled ? step.label : "",labelX:labelled ? route.labelX-step.width/2 : 0,labelY:labelled ? route.labelY : 0,labelSpan:labelled ? step.width : 0,
        startX:first.x,startY:first.y,endX:last.x,endY:last.y}
    })
  })
  return {places,edges:[...edges.filter(edge => !edge.active),...edges.filter(edge => edge.active)],width,bottom:y}
}
