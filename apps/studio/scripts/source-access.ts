import { fieldLabel, projectModel, type AppletSpec } from "../exact/generated-model.ts"
import { pickText } from "../exact/generated-labels.ts"
import { logged } from "../exact/work-generated.ts"
import type { AccessCondition } from "../exact/access-matrix.ts"
import type { AccessAction, AccessObject } from "./studio-access-map.ts"

export type SourceObject = { type: string; label: string; app: string; place: string }
export type SourceView = { access: AccessObject[]; objects: SourceObject[]; roles: Readonly<Record<string,string>> }

export function sourceView(artifacts: readonly unknown[],applets: AppletSpec[],locale = "en"): SourceView {
  const model = projectModel(artifacts,applets)
  const {words,apps,spaces} = model
  const objects = model.objects.filter(object=>!logged(model,object.type)).flatMap((object): SourceObject[]=>{
    const app = apps.find(item=>item.objects.includes(object.type)), space = app && spaces.find(item=>item.id===app.space)
    const name = app ? pickText(words.get("app:"+app.id) ?? words.get("domain:"+app.domain),locale) ?? app.label : ""
    const area = space ? pickText(words.get("space:"+space.id),locale) ?? space.label : ""
    return app ? [{type:object.type,label:pickText(words.get("plural:"+object.type) ?? words.get("objectType:"+object.type),locale) ?? object.plural,app:name,place:area && area!==name ? area+" · "+name : name}] : []
  })
  const roles = Object.fromEntries([...words].flatMap(([key,copy])=>{
    const name = key.startsWith("role:") ? pickText(copy,locale) : undefined
    return name ? [[key.slice(5),name]] : []
  }))
  return {access:sourceAccess(model,locale),objects,roles}
}

function sourceAccess({objects,actions,domains,access,words}: ReturnType<typeof projectModel>,locale: string): AccessObject[] {
  const types = new Map(objects.map(object=>[object.type,object]))
  const groups = new Map<string,AccessObject>()
  const say = (label: string,key: string) => pickText(words.get(key),locale) ?? label
  const held = (roles: Iterable<string>,conditions: AccessCondition[] = []) => new Map([...roles].map(role=>[role,conditions] as const))
  const group = (source: string,label: string,actions: AccessAction[]) => {
    const made: AccessObject = {source,label,fixed:true,origin:"source",actions}
    groups.set(source,made)
    return made
  }
  for (const {type,label} of objects) group(type,say(label,"objectType:"+type),
    [{id:type+":read",key:"read",label:"View records",detail:"",read:true,endpoint:"",holders:held(access.reads.get(type) ?? [])}])
  const area = (id: string) => groups.get(id) ?? group(id,say(domains.find(domain=>domain.id===id)?.label ?? id,"domain:"+id),[])
  for (const action of actions) {
    const own = action.bindings.filter(binding=>types.has(binding.objectType) && binding.objectType.split(".")[0]===action.domain)
    const home = own.find(binding=>action.writes.includes(binding.name)) ?? own.find(binding=>binding.mode!=="pin") ?? own[0]
    const typeOf = (name: string) => action.bindings.find(binding=>binding.name===name)?.objectType
    const apart = new Map([...action.separation.map(field=>[field,home?.objectType] as const),...action.apart.map(place=>[place.property,typeOf(place.binding) ?? home?.objectType] as const)])
    const conditions = [...apart].map(([field,type]): AccessCondition=>({kind:"apart",field:say(types.get(type ?? "")?.fields.find(item=>item.key===field)?.label ?? fieldLabel(field),"property:"+type+"."+field),operator:"",value:""}))
    const place = home ? groups.get(home.objectType)! : area(action.domain)
    place.actions.push({id:action.id,key:action.id,label:say(action.label,"action:"+action.id),detail:"",read:false,endpoint:"",holders:held(action.roles,conditions)})
  }
  const named = [...groups.values()]
  for (const item of named) if (named.some(other=>other!==item && other.label===item.label)) {
    const id = item.source.split(".")[0]!, domain = say(domains.find(entry=>entry.id===id)?.label ?? id,"domain:"+id)
    if (domain!==item.label) item.label += " · "+domain
  }
  return named
}

export const ownSource = (objects: readonly AccessObject[],modules: readonly {namespace:string}[] = []) =>
  objects.filter(object=>modules.some(module=>module.namespace===object.source.split(".")[0]))
