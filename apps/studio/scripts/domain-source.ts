import { declarationSources } from "./studio-behavior.ts"
import { actionSpec } from "./studio-actions.ts"
import { installedSource, withInstalled } from "./studio-declarations.ts"
import { stagedSource } from "./source-modules.ts"
import { lawMembers } from "./studio-laws.ts"
import type { Blueprint, DraftDomain, DraftField, DraftObject, DraftType, InstalledModule } from "../exact/studio-schema.ts"

const literal = (value:unknown) => JSON.stringify(value)
const member = /^[a-z][a-z0-9_]*$/
const namespacePattern = /^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)*$/
const typeName = /^[A-Z][A-Za-z0-9]*$/

function distinct(values:string[], label:string) {
  const seen=new Set<string>()
  for (const value of values) {
    if (seen.has(value)) throw Error(label+" · Duplicate "+value+".")
    seen.add(value)
  }
}

function checkMembers(names:string[], owner:string) {
  distinct(names,owner)
  for (const name of names) if (!member.test(name))
    throw Error(owner+" · Use lowercase letters, digits and underscores for "+name+", starting with a letter.")
}

function checkType(type:DraftType,path:string) {
  if ("inner" in type) checkType(type.inner,path)
  if (type.kind==="record") {
    distinct(type.members.map(item=>item.name),path)
    for (const field of type.members) checkType(field.type,path+"."+field.name)
  }
  if (type.kind==="int" && (!Number.isSafeInteger(type.lo) || !Number.isSafeInteger(type.hi) || type.lo>type.hi))
    throw Error(path+" · Invalid integer bounds. Use whole numbers with minimum at or below maximum.")
  if (type.kind==="decimal" && type.currencySource && type.unit)
    throw Error(path+" · Choose either a unit or a currency source.")
}

export function checkDomains(project:Blueprint,publishing:boolean) {
  const domains=project.domains ?? []
  distinct([...domains.map(d=>d.namespace),...project.objects.map(o=>o.source)],"Domain namespace")
  const modules=(project.modules ?? []).map(module=>module.namespace)
  distinct(modules,"Installed module")
  for (const name of [...domains.map(d=>d.namespace),...project.objects.map(o=>o.source)]) if (modules.includes(name.split(".")[0]!))
    throw Error("The name "+name.split(".")[0]+" belongs to an installed module. Choose another name.")
  const packs=new Set(domains.flatMap(d=>d.pack?[d.pack.id]:[]))
  const implemented=new Set(domains.flatMap(d=>d.objects.flatMap(o=>o.implements)))
  for (const domain of domains) {
    const {namespace,objects,interfaces,settings,pack}=domain
    if (!namespacePattern.test(namespace)) throw Error("Enter a stable lowercase namespace, such as inventory or inventory.parts.")
    distinct([...objects,...interfaces].map(o=>o.name),namespace)
    for (const object of [...objects,...interfaces]) {
      const owner=namespace+"."+object.name
      if (!typeName.test(object.name)) throw Error(owner+" · Start the type name with a capital letter and use only letters and digits.")
      const rows="ownedRows" in object ? object.ownedRows : []
      checkMembers([...object.fields,...object.links,...rows].map(field=>field.name),owner)
      for (const field of object.fields) checkType(field.type,owner+"."+field.name)
      if ("unique" in object) {
        if (publishing && !object.implements.length) throw Error((object.title || object.name)+" needs a kind. Open its properties and choose one.")
        distinct(object.implements,owner+" · interface")
        distinct(object.unique.map(key=>[...key].sort().join(", ")),owner+" · unique key")
        for (const key of object.unique) distinct(key,owner+" · key field")
      } else if (publishing) {
        if (!implemented.has(owner)) throw Error(owner+" · Implement this interface on an object before publishing.")
        if (object.fields.length || object.links.length || object.extends?.length || object.disjointWith?.length || object.markings?.length || object.description)
          throw Error(owner+" · This authoring version can publish interface names through implementations only. Rich interface contracts need native authoring support.")
      }
    }
    for (const setting of settings) checkType(setting.type,namespace+"."+setting.key)
    if (!publishing) continue
    for (const dependency of pack?.requires ?? []) if (!packs.has(dependency)) throw Error(namespace+" · Missing pack "+dependency+".")
    declarationSources(withInstalled(project,domain))
  }
}

function mapSource<T extends {name:string}>(values:T[],emit:(item:T)=>string) {
  return "{"+values.map(item=>literal(item.name)+": "+emit(item)).join(", ")+"}"
}

export function typeSource(type:DraftType):string {
  switch (type.kind) {
    case "record":return "T.record("+mapSource(type.members,item=>typeSource(item.type))+")"
    case "named":return "T.named("+literal(type.name)+", "+typeSource(type.inner)+")"
    case "option":return "T.option("+typeSource(type.inner)+")"
    case "list":return "T.list("+typeSource(type.inner)+", {maxLen:"+literal(type.maxLen)+"})"
    case "enum":return "T.enum("+literal(type.values)+")"
    case "decimal":case "text":case "int": {
      const {kind,...options}=type
      return "T."+kind+"("+literal(options)+")"
    }
    default:return "T."+type.kind+"()"
  }
}

function propertySource(field:DraftField) {
  let value=typeSource(field.type)
  if (field.marking!==undefined) value="T.protected("+literal(field.marking)+", "+value+")"
  if (field.collaborative) value="T.collaborative("+value+", "+literal(field.collaborative)+")"
  return value
}

const entries=(value:object)=>Object.entries(value).flatMap(([key,item])=>item===undefined?[]:[literal(key)+": "+literal(item)])
function objectSource(domain:DraftDomain,object:DraftObject,reference:(id:string)=>string) {
  const {fields,links,ownedRows,unique,implements:anchors,extends:parent,presentation,...options}=object
  const lines=[...entries({...options,fields:presentation}),...lawMembers(domain,object)]
  if (parent) lines.push("extends: "+reference(parent))
  if (anchors.length) lines.push("implements: "+literal(anchors))
  lines.push("properties: "+mapSource(fields,propertySource))
  if (links.length) lines.push("links: "+mapSource(links,link=>"T.link("+literal(link.target)+", "+literal(link.cardinality)+")"))
  if (unique.length) lines.push("unique: "+literal(unique))
  if (ownedRows.length) lines.push("ownedRows: "+mapSource(ownedRows,({name:_,of,...rest})=>
    "{"+["of: "+reference(of),...entries(rest)].join(", ")+"}"))
  return "{\n  "+lines.join(",\n  ")+"\n}"
}

export function domainProgram(domains:DraftDomain[],modules:InstalledModule[]=[]) {
  const result=['import { E, Norn, P, T } from "@norn/authoring/v2"']
  const used=new Set(domains.flatMap(d=>d.declarations.flatMap(item=>item.kind==="action" ? actionSpec(item).bindings.map(b=>b.object) : [])))
  for (const {namespace,objects} of modules) {
    const names=objects.filter(o=>used.has(namespace+"."+o.name)).map(o=>o.binding+" as "+installedSource(namespace+"."+o.name))
    if (names.length) result.push("import { "+names.join(", ")+" } from "+literal("./"+stagedSource(namespace)))
  }
  const scoped=domains.map((d,i)=>({...withInstalled({modules},d),binding:"domain"+i,objectBindings:new Map<string,string>()}))
  const types=new Map<string,{domain:string;object:DraftObject;binding:string}>()
  for (const [index,d] of scoped.entries()) {
    const {namespace,version,scope,access,timezone,readerRoles}=d
    const domain="domain"+index
    result.push("export const "+domain+" = Norn.domain("+literal({namespace,version,scope,access,timezone})+")")
    if (readerRoles) {
      if (!access.startsWith(namespace+".")) throw Error(namespace+" · The reader policy must belong to this domain.")
      result.push("export const reader"+index+" = Norn.access("+domain+", "+literal({id:access.slice(namespace.length+1),roles:readerRoles})+")")
    }
    for (const object of d.objects) {
      const binding="object"+types.size
      d.objectBindings.set(object.name,binding)
      types.set(namespace+"."+object.name,{domain,object,binding})
    }
    for (const [i,{type,...setting}] of d.settings.entries()) {
      result.push("export const setting"+index+"_"+i+" = Norn.setting("+domain+", {"+[...entries(setting),"type: "+typeSource(type)].join(", ")+"})")
    }
  }
  const done=new Set<string>(), active=new Set<string>()
  function emit(id:string):string {
    const def=types.get(id)
    if (!def) return literal(id)
    if (active.has(id)) throw Error(id+" · Circular ownership or inheritance.")
    if (!done.has(id)) {
      active.add(id)
      const spec=objectSource(scoped.find(d=>d.binding===def.domain)!,def.object,emit)
      result.push("export const "+def.binding+" = Norn.object("+def.domain+", "+spec+")")
      active.delete(id)
      done.add(id)
    }
    return def.binding
  }
  for (const id of types.keys()) emit(id)
  for (const domain of scoped) result.push(...declarationSources(domain))
  return result.join("\n\n")+"\n"
}
