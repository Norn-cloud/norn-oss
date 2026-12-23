import { projectModel, type AppletSpec } from "../exact/generated-model.ts"
import { pickText } from "../exact/generated-labels.ts"
import type { AccessCondition } from "../exact/access-matrix.ts"
import type { AccessAction, AccessObject } from "./studio-access-map.ts"

export type SourceAccess = { objects: AccessObject[]; arabic: Record<string,string> }

export function sourceAccess(artifacts: readonly unknown[],applets: AppletSpec[]): SourceAccess {
  const {objects,actions,domains,access,words} = projectModel(artifacts,applets)
  const types = new Map(objects.map(object=>[object.type,object]))
  const groups = new Map<string,AccessObject>()
  const arabic: Record<string,string> = {}
  const say = (label: string,...keys: string[]) => {
    const said = keys.map(key=>words.get(key)).find(copy=>copy?.en===label && copy.ar)
    if (said) arabic[label] = pickText(said,"ar") ?? label
    return label
  }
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
    const fields = types.get(home?.objectType ?? "")?.fields ?? []
    const apart = new Set([...action.separation,...action.apart.map(place=>place.property)])
    const conditions = [...apart].map((field): AccessCondition=>({kind:"apart",field:fields.find(item=>item.key===field)?.label ?? field.replaceAll("_"," "),operator:"",value:""}))
    const place = home ? groups.get(home.objectType)! : area(action.domain)
    place.actions.push({id:action.id,key:action.id,label:say(action.label,"action:"+action.id),detail:"",read:false,endpoint:"",holders:held(action.roles,conditions)})
  }
  const named = [...groups.values()]
  for (const item of named) if (named.some(other=>other!==item && other.label===item.label)) {
    const id = item.source.split(".")[0]!, domain = domains.find(entry=>entry.id===id)?.label ?? id
    if (domain!==item.label) item.label += " · "+say(domain,"domain:"+id)
  }
  return {objects:named,arabic}
}

export const ownSource = (objects: readonly AccessObject[],modules: readonly {namespace:string}[] = []) =>
  objects.filter(object=>modules.some(module=>module.namespace===object.source.split(".")[0]))
