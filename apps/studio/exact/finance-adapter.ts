import type { CompanyObject } from "./blueprint.ts"
import type { WorkAdapter, WorkContext } from "./work-items.ts"

export function boundFinanceAdapter(adapter:WorkAdapter,object:CompanyObject):WorkAdapter {
  if (object.kind!==adapter.id || object.source!==adapter.namespace) throw Error("Finance object and installed adapter do not match.")
  const capabilities=Object.fromEntries(adapter.roles.map(role=>{
    const duty=object.bindings[role]
    if (!duty) throw Error("A finance capability has no company duty binding.")
    return [role,duty]
  }))
  const duties=Object.values(capabilities)
  if (new Set(duties).size!==adapter.roles.length || Object.keys(object.bindings).length!==adapter.roles.length)
    throw Error("Finance capabilities must use distinct company duties.")
  const withLocalRoles=(context:WorkContext):WorkContext=>({
    ...context,
    roles:adapter.roles.filter(role=>context.roles.includes(capabilities[role]!)),
  })
  return {
    ...adapter,
    roles:duties,
    async load(context) { return adapter.load(withLocalRoles(context)) },
    ...(adapter.planImport ? {async planImport(context,source,sample) {
      return adapter.planImport!(withLocalRoles(context),source,sample)
    }} : {}),
  }
}
