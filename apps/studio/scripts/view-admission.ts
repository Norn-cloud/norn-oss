import ts from "typescript"
import { installedView } from "./view-access.ts"
import { Norn } from "@norn/authoring/v2"
import { type ViewPage } from "../exact/studio-boundary.ts"
import type { ViewWidget } from "../exact/view-widgets.ts"
import { validateViewLayout, validateViewPage, type WorkPage } from "../exact/work-pages.ts"
import { pageDeclaration } from "./page-source.ts"
import { admitDefinition, hash, type load } from "./screen-admission.ts"
import { viewExports, widgetCall } from "./view-page-source.ts"

type Artifacts = ReturnType<typeof load>["artifacts"]
type Owner = {id:string;namespace:string;roles?:readonly string[]}
type Source = {file:string;source:Capitalize<string>;namespace:string}

export function literal(v?:ts.Expression) {
  if (!v || !ts.isStringLiteral(v)) throw Error("Expected a literal binding")
  return v.text
}

export function boundPage(code:string,domain:string,namespace:string,source:string,file:string,allowLocal=false) {
  if (Buffer.byteLength(code)>16384 || code.startsWith("#!") || ts.transpileModule(code,{reportDiagnostics:true}).diagnostics?.length)
    throw Error("Invalid page source")
  const ast=ts.createSourceFile("app.screen.ts",code,ts.ScriptTarget.Latest,true,ts.ScriptKind.TS)
  const local=allowLocal && ast.statements.some(statement => ts.isImportDeclaration(statement) &&
    ts.isStringLiteral(statement.moduleSpecifier) && statement.moduleSpecifier.text==="./screens.ts")
  const {fields:[id,title,accent,...blocks],imports}=pageDeclaration(ast,
    [source,local ? "./"+file.slice(file.lastIndexOf("/")+1) : "../"+file],
    local ? "./screens.ts" : "@norn/exact-studio/screens",viewExports(domain,namespace,source))
  return {id:literal(id),title:literal(title),accent:literal(accent),blocks,imports}
}

function validateWidget(widget:ViewWidget,columns:ReturnType<typeof installedView>["columns"]) {
  const required=(key:string) => {
    const kind=columns.get(key)
    if (!kind) throw Error("Unknown or hidden view column "+key)
    return kind
  }
  const numeric=(key:string) => {
    if (!["int","decimal","quantity"].includes(required(key))) throw Error("Choose a numeric view column")
  }
  switch (widget.kind) {
    case "metrics":
      widget.columns.forEach(numeric)
      return
    case "chart":
      required(widget.label)
      numeric(widget.value)
      return
    case "gallery":
      required(widget.title)
      if (required(widget.image)!=="text") throw Error("Choose a text image reference")
      if (widget.subtitle) required(widget.subtitle)
      return
    case "timeline":
    case "calendar":
    case "roster": {
      required(widget.title)
      const kind=required(widget.start)
      if ((kind!=="date" && kind!=="instant") || (widget.end && required(widget.end)!==kind))
        throw Error("Choose matching date or instant columns")
      if (widget.group) required(widget.group)
    }
  }
}

export function admitWidgetLayout(dir:string,owner:Owner,plan:WorkPage|ViewPage,artifacts:Artifacts) {
  const {id,title,accent,source,widgets,definition}=plan
  const projection=validateViewPage({id,title,accent,source,widgets,definition},owner)
  const views=new Map<string,ReturnType<typeof installedView>["columns"]>()
  for (const widget of projection.widgets) {
    const columns=views.get(widget.view) ?? installedView(artifacts,projection.source,widget.view,owner.roles).columns
    views.set(widget.view,columns)
    validateWidget(widget,columns)
  }
  const result=admitDefinition(dir,"view-page","studio","admit_view_page","ViewPage", {
    page:id,title,source,definition,content:hash(projection),
    widgets:projection.widgets.map(widget=>({kind:widget.kind,view:widget.view,schema:hash(widget)})),
  })
  return {projection,receipt:result.receipt,policy:result.policy,laws:result.laws}
}

export function viewLayout(owner:Source & {id:string},domain:string,code:string) {
  const {id,title,accent,blocks,imports}=boundPage(code,domain,owner.namespace,owner.source,owner.file)
  const objectType=`${owner.namespace}.${owner.source}` as const
  const widgets=blocks.map(block=>widgetCall(block,imports))
  const page=Norn.page({id,title,accent,source:{kind:"object",objectType},view:widgets})
  return validateViewLayout({id,title,accent,source:page.source,widgets},owner)
}

export function admitViewPage(dir:string,owner:Source & {id:string},domain:string,code:string,
  artifacts:Artifacts,definition:string) {
  return admitWidgetLayout(dir,owner,{...viewLayout(owner,domain,code),definition},artifacts)
}
