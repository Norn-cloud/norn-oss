import type { Pick, StudioPanel } from "./studio-view.ts"

export function zoneChoice(id:string):Pick {
  return {id,label:id.replaceAll("_"," ")}
}

let catalog:{version:string;options:Pick[]} | undefined

export function zoneQuery(section:string,item:string) {
  return !item.includes("/") && (section==="ontology" || section==="model") ? "&zones="+encodeURIComponent(catalog?.version ?? "") : ""
}

export function restoreZones(panel:StudioPanel & {zoneVersion?:string;zoneNames?:string[]}):StudioPanel {
  if (!panel.zoneVersion) return panel
  const {zoneVersion,zoneNames,...view}=panel
  if (zoneNames) catalog={version:zoneVersion,options:zoneNames.map(zoneChoice)}
  if (catalog?.version!==zoneVersion) throw Error("Time zone choices changed. Reload the model.")
  const field=view.fields.find(field=>field.key==="timezone")
  if (field) field.options=field.options.concat(catalog.options)
  return view
}
