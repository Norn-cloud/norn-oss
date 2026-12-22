import { isDeepStrictEqual } from "node:util"
import type { Blueprint, DraftObject } from "../exact/studio-schema.ts"
import { typeSource } from "./model-source.ts"
import { projectIdentities } from "./studio-identity.ts"

function definitions(project:Blueprint) {
  const values=new Map<string,{value:unknown;detail:string}>()
  const objects=new Map<string,DraftObject>()
  const put=(key:string,value:unknown,detail="")=>values.set(key,{value,detail})
  for (const {objects:types,interfaces,settings,declarations,...domain} of project.domains ?? []) {
    const ns=domain.namespace
    put("domain "+ns,domain,[domain.name,domain.version,domain.timezone,domain.scope.join(", "),domain.access,domain.readerRoles?.join(", "),domain.pack?.id].filter(Boolean).join(" · "))
    for (const item of interfaces) put("interface "+ns+"."+item.name,item)
    for (const item of settings) put("setting "+ns+"."+item.key+" from "+item.effectiveFrom,item,item.effectiveTo)
    for (const item of declarations) put(item.kind+" "+ns+"."+item.id+" "+(item.owner ?? ""),item)
    for (const {identity:_,...object} of types) {
      const id=ns+"."+object.name
      objects.set(id,object)
      const {fields,links,ownedRows,unique,namingSeries,implements:anchors,...rest}=object
      put("object "+id,rest,[rest.title,rest.extends,rest.consumption].filter(Boolean).join(" · "))
      for (const field of fields) put("field "+id+"."+field.name,field,
        [typeSource(field.type),field.marking,field.collaborative?"collaborative":""].filter(Boolean).join(" · "))
      for (const link of links) put("link "+id+"."+link.name,link,link.target+" · "+link.cardinality)
      for (const row of ownedRows) put("collection "+id+"."+row.name,row,row.of+" · "+(row.cascade===false?"retain":"cascade"))
      for (const [index,key] of unique.entries()) put("key "+id+".unique_"+index,key,key.join(" + "))
      if (namingSeries) put("numbering "+id,namingSeries,[namingSeries.property ?? "number",namingSeries.prefix,namingSeries.pad ?? 5,namingSeries.reset ?? "none"].join(" · "))
      for (const anchor of anchors) put("implementation "+id+" → "+anchor,anchor)
    }
  }
  return {values,objects}
}

export function domainImpact(live:Blueprint,draft:Blueprint) {
  const before=definitions(live),after=definitions(draft)
  const changes:string[]=[],removals:string[]=[],affected:string[]=[]
  for (const [key,prior] of before.values) if (!after.values.has(key))
    removals.push("Remove "+key+(prior.detail?" · "+prior.detail:""))
  for (const [key,next] of after.values) {
    const prior=before.values.get(key)
    if (isDeepStrictEqual(prior,next)) continue
    const details=prior && prior.detail!==next.detail ? prior.detail+" → "+next.detail : next.detail
    changes.push((prior?"Change ":"Add ")+key+(details?" · "+details:""))
  }
  const looks=projectIdentities(live)
  for (const [type,next] of projectIdentities(draft)) {
    const prior=looks.get(type)
    if (prior && (prior.icon!==next.icon || prior.tone!==next.tone)) changes.push(`Change icon and colour of ${type} · ${prior.icon}, ${prior.tone} → ${next.icon}, ${next.tone}`)
  }
  for (const [id,object] of before.objects) {
    const ns=id.slice(0,id.lastIndexOf("."))
    if (!isDeepStrictEqual(object,after.objects.get(id)) ||
        !isDeepStrictEqual(before.values.get("domain "+ns),after.values.get("domain "+ns))) affected.push(id)
  }
  const dependents=new Map<string,string[]>()
  for (const [id,object] of before.objects) {
    const targets=[...object.links.map(link=>link.target),...object.ownedRows.map(row=>row.of)]
    if (object.extends) targets.push(object.extends)
    for (const target of targets) {
      const entries=dependents.get(target) ?? []
      entries.push(id)
      dependents.set(target,entries)
    }
  }
  const visited=new Set(affected)
  for (const type of affected) for (const id of dependents.get(type) ?? []) {
    if (visited.has(id)) continue
    visited.add(id)
    affected.push(id)
  }
  return {changes,removals,affected}
}
