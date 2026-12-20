import { readdirSync } from "node:fs"
import { resolve } from "node:path"
import * as Schema from "effect/Schema"
import type { ViewPage } from "../exact/studio-boundary.ts"
import { decodeStrict } from "../exact/studio-schema.ts"
import { hash } from "./screen-admission.ts"
import { scoped, type InstalledCatalog, type Target } from "./studio-compile.ts"
import { installedView } from "./view-access.ts"
import { admitWidgetLayout, viewLayout } from "./view-admission.ts"
import { checkPackProject, checkViewProject, packIds, projectFile, ReportPagesSchema, StudioPackManifestSchema, viewPackIds } from "./work-sources.ts"

const Manifest=Schema.Struct({format:Schema.Literal("norn-studio-views/1"),pages:ReportPagesSchema})

function screenSources(dir:string) {
  const ids=new Set<string>()
  const reports=viewPackIds(dir).map(pack=>{
    const folder=checkViewProject(dir,pack)
    const {pages}=decodeStrict(Manifest,JSON.parse(projectFile(resolve(folder,"studio.json"))))
    return {folder,pages,work:""}
  })
  for (const id of packIds(dir)) {
    const folder=checkPackProject(dir,id)
    const app=decodeStrict(StudioPackManifestSchema,JSON.parse(projectFile(resolve(folder,"studio.json"))))
    if (!app.reports) continue
    if (!app.module || app.object.kind==="records" ||
      app.reports.some(page=>page.file!==app.module?.file || !page.source.startsWith(app.object.source+".")))
      throw Error("Bind each report to the declared Work module.")
    reports.push({folder,pages:app.reports,work:app.module.screen ?? id.slice(4)})
  }
  return reports.flatMap(({folder,pages,work})=>{
    const sources=new Set(readdirSync(resolve(folder,"src")))
    const screens=new Set(readdirSync(resolve(folder,"exact")))
    if (work && !screens.delete(work+".screen.ts")) throw Error("Missing registered Work screen")
    const layouts=pages.map(({id,source,file,screen})=>{
      if (ids.has(id) || ids.size===24 || !screens.delete(screen+".screen.ts"))
        throw Error("Choose up to 24 different report pages and one screen per page.")
      ids.add(id)
      const matches=[file+".ts",file+".norn.ts"].filter(name=>sources.has(name))
      if (matches.length!==1) throw Error("Choose one typed module for "+id)
      const path="src/"+matches[0]
      const separator=source.indexOf(".")
      const owner={id,namespace:source.slice(0,separator),file:path,source:source.slice(separator+1) as Capitalize<string>}
      const layout=viewLayout(owner,projectFile(resolve(folder,path)),projectFile(resolve(folder,"exact",screen+".screen.ts")))
      return {owner,layout}
    })
    if (screens.size) throw Error("Register every screen in the report pack.")
    return layouts
  })
}

function bind(dir:string,layouts:ReturnType<typeof screenSources>,artifacts:InstalledCatalog["artifacts"],receipt:string) {
  const views=new Map<string,ReturnType<typeof installedView>["permits"]>()
  const pages=layouts.flatMap(({owner,layout})=>{
    const {source}=layout
    if (!artifacts.some(artifact=>artifact.artifactId===source+".entity")) return []
    const {projection}=admitWidgetLayout(dir,owner,{...layout,definition:receipt},artifacts)
    for (const {view} of projection.widgets) {
      if (!views.has(view)) views.set(view,installedView(artifacts,source,view).permits)
    }
    return [projection]
  })
  return (roles:readonly string[])=>pages.flatMap(page=>{
    const widgets=page.widgets.filter(widget=>views.get(widget.view)?.(roles))
    return widgets.length ? [{...page,widgets}] : []
  })
}

export function installedReports(dir:string) {
  const layouts=screenSources(dir)
  if (!layouts.length) return undefined
  const reportIds=new Set(layouts.map(({layout})=>layout.id))
  function checkWork(work:readonly {id:string}[]) {
    if (work.some(page=>reportIds.has(page.id))) throw Error("Report and Work pages need distinct ids.")
  }
  const byWorkspace=new Map<string,{key:string;project:ReturnType<typeof bind>}>()
  function project(target:Target,catalog:InstalledCatalog,roles:readonly string[]):ViewPage[] {
    const artifacts=scoped(target,catalog.artifacts)
    const workspace=JSON.stringify([target.id,target.environmentId])
    const key=hash([catalog.version,catalog.receiptSha256,artifacts])
    let cached=byWorkspace.get(workspace)
    if (cached?.key!==key) {
      cached={key,project:bind(dir,layouts,artifacts,catalog.receiptSha256)}
      byWorkspace.set(workspace,cached)
    }
    return cached.project(roles)
  }
  return Object.assign(project,{checkWork})
}
