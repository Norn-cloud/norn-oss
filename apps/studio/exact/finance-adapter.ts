import { modelRole, type CompanyObject } from "./blueprint.ts"
import type { WorkAdapter, WorkContext } from "./work-items.ts"

export function financeContext(object:CompanyObject,context:WorkContext):WorkContext {
  const roles=Object.keys(object.bindings).filter(key=>context.roles.includes(modelRole(object,key)))
  return {...context,roles}
}

export function boundFinanceAdapter(adapter:WorkAdapter,object:CompanyObject):WorkAdapter {
  if (object.kind!==adapter.id || object.source!==adapter.namespace) throw Error("Finance object and installed adapter do not match.")
  const duties=adapter.roles.map(key=>modelRole(object,key))
  if (new Set(duties).size!==adapter.roles.length || Object.keys(object.bindings).length!==adapter.roles.length)
    throw Error("Finance capabilities must use distinct company duties.")
  return {
    ...adapter,
    roles:duties,
    async load(context) { return adapter.load(financeContext(object,context)) },
    ...(adapter.planImport ? {async planImport(context,source,sample) {
      return adapter.planImport!(financeContext(object,context),source,sample)
    }} : {}),
  }
}
