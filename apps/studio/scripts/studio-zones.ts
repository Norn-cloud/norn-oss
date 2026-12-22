import { hash } from "./screen-admission.ts"
import type { StudioPanel } from "../exact/studio-view.ts"
import { zoneChoice } from "../exact/studio-zones.ts"

const zones=new Set(["UTC",...Intl.supportedValuesOf("timeZone")])
const names=[...zones]
const version=hash(names)
const choices=names.map(zoneChoice)
const unset={id:"",label:"Not set"}
const base=[unset]
const options=[...base,...choices]

function localOptions(current?:string) {
  return current && !zones.has(current) ? [unset,zoneChoice(current)] : base
}

export function zoneOptions(current?:string) {
  const local=localOptions(current)
  return local===base ? options : local.concat(choices)
}

export function panelWithZoneCatalog(panel:StudioPanel,known:string | null) {
  if (known===null || panel.item.includes("/") || !(panel.section==="ontology" || (panel.section==="model" && !panel.app))) return panel
  const zone=panel.fields.find(field=>field.key==="timezone")
  if (!zone) return panel
  const fields=panel.fields.map(field=>field!==zone ? field : {...field,options:localOptions(field.value)})
  return {...panel,fields,zoneVersion:version,...(known===version ? {} : {zoneNames:names})}
}
