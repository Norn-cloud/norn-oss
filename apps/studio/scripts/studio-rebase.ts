import type { AppDesign, Assignment, Blueprint, Group } from "../exact/blueprint.ts"
import { effectiveAssignments, rolesOf } from "./studio-project.ts"

export type RebaseResult = { project: Blueprint; conflicts: string[]; changes: string[] }

const clone = <T>(value: T): T => structuredClone(value)
const canonical = (value: unknown): string => {
  if (Array.isArray(value)) return `[${value.map(canonical).join(",")}]`
  if (value && typeof value === "object")
    return `{${Object.entries(value).sort(([a],[b]) => a < b ? -1 : a > b ? 1 : 0).map(([key,item]) => `${JSON.stringify(key)}:${canonical(item)}`).join(",")}}`
  return JSON.stringify(value) ?? "undefined"
}
const equal = (left: unknown, right: unknown) => canonical(left) === canonical(right)
const readable = (path: string) => path.split(".").map(part => part.replaceAll("_"," ")).join(" · ")
const own = (value: object, key: string) => Object.hasOwn(value,key)

type Context = { conflicts: string[]; changes: string[] }
function changed(ctx: Context, path: string, before: unknown, after: unknown) {
  if (!equal(before,after)) ctx.changes.push(`${readable(path)} changed`)
}
function conflict(ctx: Context, path: string, detail = "changed differently in the published release and this draft") {
  const message = `${readable(path)} ${detail}`
  if (!ctx.conflicts.includes(message)) ctx.conflicts.push(message)
}

function mergeValue(base: unknown, live: unknown, draft: unknown, path: string, ctx: Context): unknown {
  if (base === absent) {
    if (live === absent) return draft === absent ? absent : clone(draft)
    if (draft === absent || equal(live,draft)) return clone(live)
    conflict(ctx,path,"was added differently in the published release and this draft")
    return clone(live)
  }
  if (live === absent) {
    if (equal(draft,base) || draft === absent) return absent
    conflict(ctx,path,"was deleted in the published release and edited in this draft. It stays deleted")
    return absent
  }
  if (draft === absent) {
    if (equal(live,base)) return absent
    conflict(ctx,path,"was edited in the published release and deleted in this draft")
    return clone(live)
  }
  if (equal(live,base)) return clone(draft)
  if (equal(draft,base) || equal(live,draft)) return clone(live)
  if (isPlainObject(base) && isPlainObject(live) && isPlainObject(draft)) {
    const result: Record<string,unknown> = {}
    for (const key of new Set([...Object.keys(base),...Object.keys(live),...Object.keys(draft)])) {
      const bHas = own(base,key), lHas = own(live,key), dHas = own(draft,key)
      const value = mergeValue(bHas ? base[key] : absent,lHas ? live[key] : absent,dHas ? draft[key] : absent,`${path}.${key}`,ctx)
      if (value !== absent) result[key] = value
    }
    return result
  }
  if (Array.isArray(base) && Array.isArray(live) && Array.isArray(draft)) {
    if ([...base,...live,...draft].every(value => typeof value === "string"))
      return mergeSet(base as string[],live as string[],draft as string[])
    if ([...base,...live,...draft].every(isPlainObject)) {
      const sample = [...base,...live,...draft][0] as Record<string,unknown> | undefined
      if (!sample) return []
      const identity = typeof sample.key === "string" ? (item:Record<string,unknown>)=>String(item.key)
        : typeof sample.column === "string" && typeof sample.field === "string" ? (item:Record<string,unknown>)=>String(item.field)
          : typeof sample.action === "string" && typeof sample.user === "string" ? (item:Record<string,unknown>)=>canonical([item.action,item.user])
            : typeof sample.app === "string" && typeof sample.role === "string" ? (item:Record<string,unknown>)=>canonical([item.app,item.role])
              : null
      if (identity) return mergeKeyed(base as Record<string,unknown>[],live as Record<string,unknown>[],draft as Record<string,unknown>[],identity,path,ctx)
    }
    conflict(ctx,path)
    return clone(live)
  }
  conflict(ctx,path)
  return clone(live)
}

const absent = Symbol("absent")
function isPlainObject(value: unknown): value is Record<string,unknown> {
  return !!value && typeof value === "object" && !Array.isArray(value) && Object.getPrototypeOf(value) === Object.prototype
}

function mergeSet<T>(base: T[], live: T[], draft: T[]): T[] {
  const b = new Set(base.map(canonical)), l = new Set(live.map(canonical)), d = new Set(draft.map(canonical))
  const values = new Map([...base,...live,...draft].map(value => [canonical(value),value]))
  const included = [...values.keys()].filter(key => {
    const was = b.has(key), inLive = l.has(key), inDraft = d.has(key)
    if (inLive === was) return inDraft
    if (inDraft === was || inLive === inDraft) return inLive
    return inLive
  })
  const preferred = [...live,...draft]
  return preferred.filter((value,index) => included.includes(canonical(value)) &&
    preferred.findIndex(candidate => canonical(candidate) === canonical(value)) === index)
    .map(value => clone(values.get(canonical(value))!))
}

function mergeKeyed<T>(base: T[], live: T[], draft: T[], keyOf: (value:T)=>string, path: string, ctx: Context): T[] {
  const index = (items:T[], side:string) => {
    const map = new Map<string,T>()
    for (const item of items) {
      const key = keyOf(item)
      if (map.has(key)) conflict(ctx,path,`has a duplicate ${side} item`)
      map.set(key,item)
    }
    return map
  }
  const b = index(base,"base"), l = index(live,"published"), d = index(draft,"draft")
  const merged = new Map<string,T>()
  for (const key of new Set([...b.keys(),...l.keys(),...d.keys()])) {
    const before = b.get(key), current = l.get(key), proposal = d.get(key)
    if (before === undefined) {
      if (current !== undefined && proposal !== undefined && !equal(current,proposal)) {
        conflict(ctx,`${path}.${key}`,"was added differently in the published release and this draft")
        merged.set(key,clone(current))
      } else if (current !== undefined || proposal !== undefined) merged.set(key,clone(current ?? proposal!))
      continue
    }
    if (current === undefined && proposal === undefined) continue
    if (current === undefined) {
      if (!equal(proposal,before)) conflict(ctx,`${path}.${key}`,"was deleted in the published release and edited in this draft. It stays deleted")
      continue
    }
    if (proposal === undefined) {
      if (!equal(current,before)) conflict(ctx,`${path}.${key}`,"was edited in the published release and deleted in this draft")
      if (equal(current,before)) continue
      merged.set(key,clone(current))
      continue
    }
    merged.set(key,mergeValue(before,current,proposal,`${path}.${key}`,ctx) as T)
  }
  const shared = (key: string) => b.has(key) && l.has(key) && d.has(key)
  const prior = base.map(keyOf).filter(shared)
  const current = live.map(keyOf).filter(key => merged.has(key))
  const proposal = draft.map(keyOf).filter(key => merged.has(key))
  const liveOrder = current.filter(shared), draftOrder = proposal.filter(shared)
  const liveMoved = !equal(liveOrder,prior), draftMoved = !equal(draftOrder,prior)
  if (liveMoved && draftMoved && !equal(liveOrder,draftOrder)) conflict(ctx,`${path} order`)
  const useDraft = draftMoved && !liveMoved
  const order = useDraft ? proposal.slice() : current.slice()
  const other = useDraft ? current : proposal
  for (let i=0;i<other.length;i++) {
    const key = other[i]!
    if (order.includes(key)) continue
    const before = other.slice(0,i).filter(id => order.includes(id))
    const after = other.slice(i+1).filter(id => order.includes(id))
    const left = Math.max(-1,...before.map(id => order.indexOf(id)))
    const right = Math.min(order.length,...after.map(id => order.indexOf(id)))
    if (left >= right) conflict(ctx,`${path} order`,"cannot preserve the position of " + key)
    order.splice(right,0,key)
  }
  return order.map(key => merged.get(key)!)
}

function mergeApps(base: AppDesign[], live: AppDesign[], draft: AppDesign[], ctx: Context) {
  return mergeKeyed(base,live,draft,item => item.id,"apps",ctx)
}

function grantsByPerson(assignments: Assignment[]) {
  const result = new Map<string,string[]>()
  for (const grant of assignments) {
    const key = JSON.stringify([grant.app,grant.user])
    result.set(key,[...(result.get(key) ?? []),grant.role].sort())
  }
  return result
}
function mergeAssignments(base: Assignment[],live: Assignment[],draft: Assignment[],ctx:Context):Assignment[] {
  const b=grantsByPerson(base), l=grantsByPerson(live), d=grantsByPerson(draft)
  if (equal(base,draft) || equal(live,draft)) return clone(live)
  if (equal(base,live)) return clone(draft)
  const merged: Assignment[]=[]
  for (const key of new Set([...b.keys(),...l.keys(),...d.keys()])) {
    const br=b.get(key) ?? [], lr=l.get(key) ?? [], dr=d.get(key) ?? []
    let roles:string[]
    if (equal(lr,br)) roles=dr
    else if (equal(dr,br) || equal(lr,dr)) roles=lr
    else {
      const [app,user]=JSON.parse(key) as [string,string]
      conflict(ctx,`access.${app}.${user}`,"changed differently. Published access is kept")
      roles=lr
    }
    const [app,user]=JSON.parse(key) as [string,string]
    for (const role of roles) merged.push({app,user,role})
  }
  return merged
}

function mergeGroup(base:Group,live:Group,draft:Group,ctx:Context):Group {
  const result=mergeValue(base,live,draft,`groups.${base.key}`,ctx) as Group
  const appIds=new Set([...base.duties,...live.duties,...draft.duties].map(duty=>duty.app))
  for (const app of appIds) {
    const select=(group:Group)=>group.duties.filter(duty=>duty.app===app).sort((a,b)=>a.role < b.role ? -1 : a.role > b.role ? 1 : 0)
    const b=select(base),l=select(live),d=select(draft)
    if (!equal(l,b) && !equal(d,b) && !equal(l,d)) {
      conflict(ctx,`groups.${base.key}.${app} duties`,"changed differently. Published duties are kept")
      result.duties=[...result.duties.filter(duty=>duty.app!==app),...clone(l)]
    }
  }
  return result
}

function mergeGroups(base:Group[],live:Group[],draft:Group[],ctx:Context) {
  return mergeKeyed(base,live,draft,item=>item.key,"groups",ctx).map(group=>{
    const before=base.find(item=>item.key===group.key),current=live.find(item=>item.key===group.key),proposal=draft.find(item=>item.key===group.key)
    return before&&current&&proposal?mergeGroup(before,current,proposal,ctx):group
  })
}

export function rebaseDraft(base:Blueprint,live:Blueprint,draft:Blueprint):RebaseResult {
  const ctx:Context={conflicts:[],changes:[]}
  const apps=mergeApps(base.apps,live.apps,draft.apps,ctx)
  const assignments=mergeAssignments(base.assignments,live.assignments,draft.assignments,ctx)
  const groups=mergeGroups(base.groups??[],live.groups??[],draft.groups??[],ctx)
  const project:Blueprint={apps,assignments,groups}
  const known = new Set([...effectiveAssignments(live),...effectiveAssignments(draft)].map(canonical))
  const prior = new Set(effectiveAssignments(base).map(canonical))
  const published = new Set(effectiveAssignments(live).map(canonical))
  for (const grant of effectiveAssignments(project)) {
    const key = canonical(grant)
    if (!known.has(key) || (prior.has(key) && !published.has(key)))
      conflict(ctx,`access.${grant.app}.${grant.user}.${grant.role}`,"would create or restore access by combining separate changes")
  }
  const validApps=new Map(apps.map(app=>[app.id,app]))
  const checkGrant=(appId:string,role:string,path:string)=>{
    const app=validApps.get(appId)
    const exists=app && rolesOf(app).some(item=>item.key===role)
    if (!exists) conflict(ctx,path,"refers to an app or duty that no longer exists")
  }
  for (const grant of assignments) checkGrant(grant.app,grant.role,`access.${grant.app}.${grant.user}.${grant.role}`)
  for (const group of groups) for (const duty of group.duties) checkGrant(duty.app,duty.role,`groups.${group.key}.${duty.app}.${duty.role}`)
  for (const app of new Set([...base.apps,...live.apps,...draft.apps].map(item=>item.id)))
    if (!equal(base.apps.find(item=>item.id===app),project.apps.find(item=>item.id===app))) changed(ctx,`app ${app}`,base.apps.find(item=>item.id===app),project.apps.find(item=>item.id===app))
  if (!equal(base.assignments,assignments)) changed(ctx,"direct access",base.assignments,assignments)
  if (!equal(base.groups??[],groups)) changed(ctx,"workspace groups",base.groups??[],groups)
  return {project,conflicts:ctx.conflicts,changes:[...new Set(ctx.changes)]}
}
