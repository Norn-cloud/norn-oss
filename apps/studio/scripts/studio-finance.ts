import ts from "typescript"
import * as Schema from "effect/Schema"
import type { Blueprint, CompanyObject } from "../exact/blueprint.ts"
import { adapters } from "../exact/operations.ts"
import { dutyOf } from "./studio-ontology.ts"
import { createHash } from "node:crypto"
import { projectFile, workModule } from "./work-sources.ts"
import { load } from "./screen-admission.ts"
import { installedView } from "./view-access.ts"
import { wideReads } from "./wide-reads.ts"

const grantMap=Schema.Record(Schema.String,Schema.Array(Schema.String))
const accessSchema=Schema.Struct({
  policyId:Schema.String,
  grants:grantMap,
  reveal:Schema.optional(grantMap),
  declassify:Schema.optional(grantMap),
  abac:Schema.optional(Schema.Struct({
    makerChecker:Schema.optional(Schema.Array(Schema.Struct({action:Schema.String,requesterField:Schema.String}))),
  })),
})
type Artifact = ReturnType<typeof load>["artifacts"][number]
export type NativePolicy=ReturnType<typeof nativePolicy>
export type FinancePolicyReader=(object:CompanyObject)=>NativePolicy

function nativePolicy(object:CompanyObject,artifacts:Artifact[],installed:boolean) {
  const adapter=adapters.find(item=>item.id===object.kind)
  if (!adapter || adapter.namespace!==object.source) throw Error("The native access definition is missing.")
  const extension=(artifact:Artifact) => artifact.payload.extensions?.["norn.v2/1.0.0"]
  const actions=new Set(adapter.actions)
  const ids=new Set<string>(), timezones=new Set<string>()
  for (const artifact of artifacts) {
    const action=extension(artifact)?.action
    if (action?.contract?.actionId && actions.delete(action.contract.actionId)) {
      ids.add(action.access)
      timezones.add(action.timezone ?? "UTC")
    }
  }
  if (actions.size || ids.size!==1) throw Error("The installed actions need one unambiguous finance policy.")
  const timezone = [...timezones][0]
  if (timezones.size !== 1 || typeof timezone !== "string" || !timezone)
    throw Error("The installed finance actions must use the same business calendar.")
  const [id]=ids
  const candidates=artifacts.filter(artifact=>artifact.artifactId===id+".policy")
  if (candidates.length!==1) throw Error("The installed finance policy is missing or ambiguous.")
  const policy=Schema.decodeUnknownSync(accessSchema)(extension(candidates[0]!)?.access)
  const keys=new Map(adapter.roles.map(role=>{
    const duty=dutyOf(object,role)
    return [installed ? duty : role,duty]
  }))
  if (policy.policyId!==id || keys.size!==adapter.roles.length || [...keys.keys()].some(key=>!Object.hasOwn(policy.grants,key)))
    throw Error("The installed permissions differ from the company bindings.")
  const translate=(source:typeof policy.grants={})=>Object.fromEntries(Object.entries(source).map(([role,grants])=>{
    const duty=keys.get(role)
    if (!duty) throw Error("Bind each installed permission to a company role.")
    return [duty,grants] as const
  }))
  const grants=translate(policy.grants)
  if (Object.values(grants).some(list=>list.some(action=>!adapter.actions.includes(action))))
    throw Error("The finance policy refers to an unavailable action.")
  const policies=new Map<string,ReturnType<typeof installedView>["permits"]>()
  const canReadView=(source:string,id:string,assigned:readonly string[])=>{
    if (!source.startsWith(object.source+".") || !id.startsWith(object.source+".")) return false
    const key=source+"/"+id
    const permits=policies.get(key) ?? installedView(artifacts,source,id,[...keys.keys()]).permits
    policies.set(key,permits)
    return permits([...keys].filter(([,duty])=>assigned.includes(duty)).map(([role])=>role))
  }
  const wide=wideReads(artifacts).filter(read=>read.type.startsWith(object.source+".") && keys.has(read.role))
    .map(read=>({...read,role:keys.get(read.role)!,limited:read.limited.flatMap(role=>keys.get(role) ?? [])}))
  return {...policy,wide,timezone,grants,reveal:translate(policy.reveal),declassify:translate(policy.declassify),canReadView}
}

export function installedFinance(project:Blueprint,artifacts:Artifact[]):FinancePolicyReader {
  const policies=new Map<string,NativePolicy>()
  for (const object of project.objects) if (object.kind!=="records")
    policies.set(object.source,nativePolicy(object,artifacts,true))
  return object=>{
    const policy=policies.get(object.source)
    if (!policy) throw Error("The published finance policy is missing.")
    return policy
  }
}

export function createFinancePolicyReader(dir:string):FinancePolicyReader {
  const admitted=new Map<string,{hash:string;artifacts:Artifact[]}>()
  return object=>{
    if (object.kind==="records") throw Error("Choose a finance definition.")
    const module=workModule(dir,object.kind)
    const source=projectFile(module.domainPath)
    const digest=createHash("sha256").update(source).digest("hex")
    const cached=admitted.get(object.kind)
    if (cached?.hash!==digest) {
      const checked=load(dir,module.file)
      admitted.set(object.kind,{hash:digest,artifacts:checked.artifacts})
    }
    return nativePolicy(object,admitted.get(object.kind)!.artifacts,false)
  }
}

function propertyName(property:ts.PropertyName) {
  if (ts.isIdentifier(property) || ts.isStringLiteral(property)) return property.text
  throw Error("Use literal roles in the installed access policy.")
}

export function bindFinanceAccess(source:string,object:CompanyObject) {
  if (object.kind==="records") return source
  const adapter=adapters.find(item=>item.id===object.kind)
  if (!adapter || Object.keys(object.bindings).length!==adapter.roles.length ||
      adapter.roles.some(role=>typeof object.bindings[role]!=="string")) throw Error("Bind every finance capability to one company role.")
  const file=ts.createSourceFile("finance.norn.ts",source,ts.ScriptTarget.Latest,true,ts.ScriptKind.TS)
  const patches:{start:number;end:number;text:string}[]=[]
  const seen=new Set<string>()
  const accessRoles=new Set<string>()
  function visit(node:ts.Node) {
    if (ts.isCallExpression(node) && node.expression.getText(file)==="Norn.access") {
      const declaration=node.arguments[1]
      if (!declaration || !ts.isObjectLiteralExpression(declaration)) throw Error("Review the finance access declaration before binding company roles.")
      let accessId=""
      for (const prop of declaration.properties) if (ts.isPropertyAssignment(prop) && ts.isIdentifier(prop.name) && prop.name.text==="id" && ts.isStringLiteral(prop.initializer)) accessId=prop.initializer.text
      if (!accessId || seen.has(accessId)) throw Error("The finance access declaration is missing a unique id.")
      seen.add(accessId)
      for (const section of declaration.properties) {
        if (!ts.isPropertyAssignment(section) || !ts.isIdentifier(section.name)) continue
        if (section.name.text==="roles") {
          if (!ts.isArrayLiteralExpression(section.initializer)) throw Error("Finance access roles must use an explicit list.")
          for (const entry of section.initializer.elements) {
            if (!ts.isStringLiteral(entry)) throw Error("Finance access roles must be literal names.")
            const role=entry.text,duty=object.bindings[role]
            if (!duty) throw Error("The finance access policy contains an unbound role.")
            accessRoles.add(role)
            if (duty!==role) patches.push({start:entry.getStart(file),end:entry.getEnd(),text:JSON.stringify(duty)})
          }
          continue
        }
        if (!["grants","reveal","declassify"].includes(section.name.text)) continue
        if (!ts.isObjectLiteralExpression(section.initializer)) throw Error("Finance access roles must use explicit object literals.")
        for (const entry of section.initializer.properties) {
          if (!ts.isPropertyAssignment(entry) || ts.isComputedPropertyName(entry.name)) throw Error("Finance access roles must use explicit property names.")
          const role=propertyName(entry.name)
          const duty=object.bindings[role]
          if (!duty) throw Error("The finance access policy contains an unbound role.")
          accessRoles.add(role)
          if (duty!==role) patches.push({start:entry.name.getStart(file),end:entry.name.getEnd(),text:JSON.stringify(duty)})
        }
      }
    }
    ts.forEachChild(node,visit)
  }
  visit(file)
  if (!seen.size || adapter.roles.some(role=>!accessRoles.has(role))) throw Error("The finance policy does not expose every declared capability.")
  for (const patch of patches.sort((a,b)=>b.start-a.start)) source=source.slice(0,patch.start)+patch.text+source.slice(patch.end)
  return source
}

export function financeRoleActions(object:CompanyObject,key:string,readPolicy:FinancePolicyReader) {
  const policy=readPolicy(object)
  const duty=dutyOf(object,key)
  return [
    ...(policy.grants[duty]??[]),
    ...(policy.reveal[duty]??[]).map(field=>"Reveal "+field),
    ...(policy.declassify[duty]??[]).map(field=>"Share "+field),
  ]
}
