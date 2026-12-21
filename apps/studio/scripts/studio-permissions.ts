import type { WorkPage } from "../exact/work-pages.ts"
import type { Blueprint, CompanyObject } from "../exact/blueprint.ts"
import { recordAccess } from "../exact/records.ts"
import { companyGrants, dutyOf, rolesOf } from "./studio-ontology.ts"
import type { FinancePolicyReader } from "./studio-finance.ts"
import { abilities } from "../exact/security-model.ts"

export function objectPolicy(object:CompanyObject) {
  const {source,kind,history,bindings,model}=object
  return [source,kind,history,bindings,model.roles,model.initial,
    model.fields.map(field=>[field.key,field.kind,field.required]),
    model.rules.map(rule=>[rule.key,rule.on,rule.kind,rule.combine,rule.conditions,rule.when,rule.field,rule.operator,rule.value]),
    model.steps.map(step=>[step.key,step.from,step.to,step.role,step.independent,step.when,step.task!==false]),
  ]
}

export type ObjectGrant = { user:string; duty:string; source:string; role:string }
export function objectGrants(project:Blueprint) {
  const members=new Map<string,string[]>()
  for (const {user,duty} of companyGrants(project)) {
    const users=members.get(duty) ?? []
    users.push(user)
    members.set(duty,users)
  }
  const grants:ObjectGrant[]=[]
  for (const object of project.objects) for (const {key} of rolesOf(object)) {
    const duty=dutyOf(object,key)
    for (const user of members.get(duty) ?? []) {
      grants.push({user,duty,source:object.source,role:key})
      if (grants.length>4096) throw Error("Reduce effective object permissions across direct assignments and groups.")
    }
  }
  return grants
}

export function governedSources(project:Blueprint,user:string) {
  const roles=new Set(companyGrants(project).filter(grant=>grant.user===user).map(grant=>grant.duty))
  return [...new Set(abilities(project).filter(item=>item.source!=="generated" && roles.has(item.role)).map(item=>item.namespace))]
}

export function objectActions(object:CompanyObject,readPolicy?:FinancePolicyReader) {
  if (object.kind==="records") return recordAccess(object).actions
  if (!readPolicy) throw Error("The admitted finance policy is required.")
  const policy=readPolicy(object)
  return Object.entries(policy.grants).flatMap(([role,grants])=>grants.map(grant=>({
    id:grant, roles:[role],
  })))
}

export function readableViews(project:Blueprint,roles:string[],policy:FinancePolicyReader,pages:readonly WorkPage[]) {
  const views=new Set<string>()
  const checked=new Set<string>()
  for (const page of pages) {
    if (!page.widgets?.length) continue
    const source=page.source.split(".")[0]!
    const object=project.objects.find(item=>item.source===source)
    if (!object || object.kind==="records" || !Object.values(object.bindings).some(role=>roles.includes(role))) continue
    const access=policy(object)
    for (const {view} of page.widgets) {
      const key=page.source+"/"+view
      if (checked.has(key)) continue
      checked.add(key)
      if (access.canReadView(page.source,view,roles)) views.add(view)
    }
  }
  return views
}

export function allowedEndpoints(project:Blueprint,roles:string[],readPolicy:FinancePolicyReader,assignedPages:readonly WorkPage[]=[]) {
  const sources=new Set<string>(), actions=new Set<string>()
  const assigned=new Set(roles)
  for (const ability of abilities(project)) if (ability.source!=="generated" && assigned.has(ability.role)) {
    sources.add(ability.namespace)
    if (ability.kind==="act") actions.add(ability.target)
  }
  for (const object of project.objects) {
    if (!Object.values(object.bindings).some(role=>assigned.has(role))) continue
    sources.add(object.source)
    for (const action of objectActions(object,readPolicy)) if (action.roles.some(role=>assigned.has(role))) actions.add(action.id)
  }
  for (const domain of project.domains ?? []) {
    if (!domain.readerRoles?.some(role=>assigned.has(role))) continue
    for (const declaration of domain.declarations) if (declaration.kind==="action")
      actions.add(domain.namespace+"."+declaration.id)
  }
  const views=readableViews(project,roles,readPolicy,assignedPages)
  return (endpoint:string) => {
    if (endpoint.startsWith("/v1/views/")) return views.has(endpoint.slice("/v1/views/".length))
    const action = /^\/v2\/actions\/([a-z0-9_]+(?:\.[a-z0-9_]+)+)(?:\/|$)/.exec(endpoint)
    if (action) return actions.has(action[1]!)
    const object = /^\/v1\/objects\/([a-z][a-z0-9_]*)\.[A-Z][A-Za-z0-9_]*(?:\/|$)/.exec(endpoint)
    return !!object && sources.has(object[1]!)
  }
}
