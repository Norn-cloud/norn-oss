import type { Assignment, Blueprint, Group } from "../exact/blueprint.ts"
import { companyGrants } from "./studio-ontology.ts"
import { objectActions, objectGrants, objectPolicy } from "./studio-permissions.ts"
import { mergeSourceRules, sourceRuleChanges, type SourceObject } from "./source-rules.ts"
import type { FinancePolicyReader } from "./studio-finance.ts"

export type RebaseResult = { project: Blueprint; conflicts: string[]; changes: string[] }

function clone<T>(value: T): T {
  return structuredClone(value)
}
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
  if (path.startsWith("domains.")) {
    conflict(ctx,path)
    return clone(live)
  }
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
            : typeof sample.id === "string" ? (item:Record<string,unknown>)=>String(item.id) : null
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

function grantsByPerson(assignments: Assignment[]) {
  const result = new Map<string,string[]>()
  for (const grant of assignments) result.set(grant.user,[...(result.get(grant.user) ?? []),grant.duty].sort())
  return result
}
function mergeAssignments(base: Assignment[],live: Assignment[],draft: Assignment[],ctx:Context):Assignment[] {
  if (equal(base,draft) || equal(live,draft)) return clone(live)
  if (equal(base,live)) return clone(draft)
  const b=grantsByPerson(base), l=grantsByPerson(live), d=grantsByPerson(draft)
  const merged: Assignment[]=[]
  for (const user of new Set([...b.keys(),...l.keys(),...d.keys()])) {
    const before=b.get(user) ?? [], current=l.get(user) ?? [], proposal=d.get(user) ?? []
    if (!equal(current,before) && !equal(proposal,before) && !equal(current,proposal))
      conflict(ctx,`access.${user}`,"changed differently. Published access is kept")
    for (const duty of equal(current,before) ? proposal : current) merged.push({user,duty})
  }
  return merged
}

function mergeGroup(base:Group,live:Group,draft:Group,ctx:Context):Group {
  const result=mergeValue(base,live,draft,`groups.${base.key}`,ctx) as Group
  const sorted=(group:Group)=>[...group.duties].sort()
  const b=sorted(base),l=sorted(live),d=sorted(draft)
  if (!equal(l,b) && !equal(d,b) && !equal(l,d)) {
    conflict(ctx,`groups.${base.key} roles`,"changed differently. Published roles are kept")
    result.duties=clone(live.duties)
  }
  return result
}

function mergeGroups(base:Group[],live:Group[],draft:Group[],ctx:Context) {
  return mergeKeyed(base,live,draft,item=>item.key,"groups",ctx).map(group=>{
    const before=base.find(item=>item.key===group.key),current=live.find(item=>item.key===group.key),proposal=draft.find(item=>item.key===group.key)
    return before&&current&&proposal?mergeGroup(before,current,proposal,ctx):group
  })
}

function permissions(project:Blueprint,readPolicy?:FinancePolicyReader) {
  const result=new Map<string,{path:string;policy?:string}>()
  const policies=new Map(project.objects.map(object=>[object.source,canonical(objectPolicy(object))]))
  const actions=new Map(project.objects.map(object=>[object.source,objectActions(object,readPolicy)]))
  for (const {user,duty} of companyGrants(project)) result.set(canonical([user,duty]),{path:`access.${user}.${duty}`})
  for (const {source,user,role,duty} of objectGrants(project)) {
    const permission={path:`access.${source}.${user}.${role}`,policy:policies.get(source)!}
    result.set(canonical([user,source,role,duty]),permission)
    for (const action of actions.get(source) ?? []) if (action.roles.includes(duty))
      result.set(canonical([user,source,role,duty,action.id]),permission)
  }
  return result
}

export function rebaseDraft(base:Blueprint,live:Blueprint,draft:Blueprint,readPolicy?:FinancePolicyReader,installed:readonly SourceObject[]=[]):RebaseResult {
  const ctx:Context={conflicts:[],changes:[]}
  const objects=mergeKeyed(base.objects,live.objects,draft.objects,item=>item.source,"objects",ctx)
  const duties=mergeKeyed(base.duties,live.duties,draft.duties,item=>item.id,"duties",ctx)
  const apps=mergeKeyed(base.apps,live.apps,draft.apps,item=>item.id,"apps",ctx)
  const assignments=mergeAssignments(base.assignments,live.assignments,draft.assignments,ctx)
  const groups=mergeGroups(base.groups??[],live.groups??[],draft.groups??[],ctx)
  const domains=mergeKeyed(base.domains ?? [],live.domains ?? [],draft.domains ?? [],item=>item.namespace,"domains",ctx)
  const rules=mergeSourceRules(base.sourceRules ?? [],live.sourceRules ?? [],draft.sourceRules ?? [])
  ctx.conflicts.push(...rules.conflicts)
  const project:Blueprint={...rules.rules.length ? {sourceRules:clone(rules.rules)} : {},...live.modules ? {modules:clone(live.modules)} : {},domains,objects,duties,apps,assignments,groups}
  ctx.changes.push(...sourceRuleChanges(base.sourceRules ?? [],rules.rules,installed))
  changed(ctx,"domains",base.domains ?? [],domains)
  const validDuties=new Set(duties.map(item=>item.id))
  const checkGrant=(duty:string,path:string)=>{
    if (!validDuties.has(duty)) conflict(ctx,path,"refers to a role that no longer exists")
  }
  for (const grant of assignments) checkGrant(grant.duty,`access.${grant.user}.${grant.duty}`)
  for (const group of groups) for (const duty of group.duties) checkGrant(duty,`groups.${group.key}.${duty}`)
  for (const object of objects) for (const duty of Object.values(object.bindings))
    checkGrant(duty,`objects.${object.source}.${duty}`)
  for (const app of apps) if (!objects.some(object=>object.source===app.source))
    conflict(ctx,`apps.${app.id}`,"refers to an object that no longer exists")
  if (!ctx.conflicts.length) {
    try {
      const prior=permissions(base,readPolicy), published=permissions(live,readPolicy), proposed=permissions(draft,readPolicy)
      for (const [key,{path,policy}] of permissions(project,readPolicy)) {
        const exists=published.has(key)
        if (!exists && (!proposed.has(key) || prior.has(key)))
          conflict(ctx,path,"would create or restore access by combining separate changes")
        else if (policy && !prior.has(key) && policy!==published.get(key)?.policy && policy!==proposed.get(key)?.policy)
          conflict(ctx,path,"would combine a new grant with a separate policy change")
      }
    } catch (error) {
      conflict(ctx,"access",error instanceof Error ? error.message : "cannot combine these changes safely")
    }
  }
  for (const source of new Set([...base.objects,...objects].map(item=>item.source)))
    changed(ctx,`object ${source}`,base.objects.find(item=>item.source===source),objects.find(item=>item.source===source))
  for (const app of new Set([...base.apps,...apps].map(item=>item.id)))
    changed(ctx,`app ${app}`,base.apps.find(item=>item.id===app),apps.find(item=>item.id===app))
  changed(ctx,"company roles",base.duties,duties)
  changed(ctx,"direct access",base.assignments,assignments)
  changed(ctx,"workspace groups",base.groups??[],groups)
  return {project,conflicts:ctx.conflicts,changes:[...new Set(ctx.changes)]}
}
