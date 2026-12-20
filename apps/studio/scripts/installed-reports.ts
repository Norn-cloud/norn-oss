import { readdirSync } from "node:fs"
import { resolve } from "node:path"
import * as Schema from "effect/Schema"
import type { ViewPage } from "../exact/studio-boundary.ts"
import { decodeStrict } from "../exact/studio-schema.ts"
import { hash } from "./screen-admission.ts"
import { scoped, type InstalledCatalog, type Target } from "./studio-compile.ts"
import { installedView } from "./view-access.ts"
import { admitViewPage } from "./view-admission.ts"
import { checkViewProject, projectFile, viewPackIds } from "./work-sources.ts"

const Stem=Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_-]{0,62}$/))
const Manifest=Schema.Struct({
  format:Schema.Literal("norn-studio-views/1"),
  pages:Schema.Array(Schema.Struct({
    id:Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9-]{0,39}$/)),
    source:Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_]{0,63}\.[A-Z][a-zA-Z0-9_]{0,63}$/)),
    file:Stem,screen:Stem,
  })).check(Schema.isMinLength(1),Schema.isMaxLength(24)),
})

function screenSources(dir:string) {
  const ids=new Set<string>()
  return viewPackIds(dir).flatMap(pack=>{
    const folder=checkViewProject(dir,pack)
    const manifest=decodeStrict(Manifest,JSON.parse(projectFile(resolve(folder,"studio.json"))))
    const sources=new Set(readdirSync(resolve(folder,"src")))
    const screens=new Set(readdirSync(resolve(folder,"exact")))
    const layouts=manifest.pages.map(({id,source,file,screen})=>{
      if (ids.has(id) || ids.size===24 || !screens.delete(screen+".screen.ts"))
        throw Error("Choose up to 24 different report pages and one screen per page.")
      ids.add(id)
      const matches=[file+".ts",file+".norn.ts"].filter(name=>sources.has(name))
      if (matches.length!==1) throw Error("Choose one typed module for "+id)
      const path="src/"+matches[0]
      const separator=source.indexOf(".")
      const owner={id,namespace:source.slice(0,separator),file:path,source:source.slice(separator+1) as Capitalize<string>}
      return {owner,source,domain:projectFile(resolve(folder,path)),code:projectFile(resolve(folder,"exact",screen+".screen.ts"))}
    })
    if (screens.size) throw Error("Register every screen in the report pack.")
    return layouts
  })
}

function bind(dir:string,layouts:ReturnType<typeof screenSources>,artifacts:InstalledCatalog["artifacts"],receipt:string) {
  const views=new Map<string,ReturnType<typeof installedView>["permits"]>()
  const pages=layouts.flatMap(({owner,source,code,domain})=>{
    if (!artifacts.some(artifact=>artifact.artifactId===source+".entity")) return []
    const {projection}=admitViewPage(dir,owner,domain,code,artifacts,receipt)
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
  const byWorkspace=new Map<string,{key:string;project:ReturnType<typeof bind>}>()
  return (target:Target,catalog:InstalledCatalog,roles:readonly string[]):ViewPage[]=>{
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
}
