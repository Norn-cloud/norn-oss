import ts from "typescript"
import * as Schema from "effect/Schema"
import { isDeepStrictEqual } from "node:util"
import { Norn } from "@norn/authoring/v2"
import { type ViewPage } from "../exact/studio-boundary.ts"
import type { ViewWidget } from "../exact/view-widgets.ts"
import { validateViewPage, type WorkPage } from "../exact/work-pages.ts"
import { pageDeclaration } from "./page-source.ts"
import { admitDefinition, hash, type load } from "./screen-admission.ts"
import { viewExports, widgetCall } from "./view-page-source.ts"

type Artifacts = ReturnType<typeof load>["artifacts"]
type Owner = {id:string;namespace:string;roles?:readonly string[]}
type Source = {file:string;source:Capitalize<string>;namespace:string}

const Key=Schema.String.check(Schema.isPattern(/^[a-zA-Z][a-zA-Z0-9_-]{0,63}$/))
const Scalar=Schema.Literals(["int","decimal","quantity","bool","text","enum","currency","date","instant","duration"])
const Type=Schema.Union([Schema.Struct({kind:Scalar}),Schema.Struct({kind:Schema.Literal("option"),inner:Schema.Struct({kind:Scalar})})])
const Flags=Schema.Struct({hidden:Schema.optionalKey(Schema.Boolean),technical:Schema.optionalKey(Schema.Boolean)})
const Presentation=Schema.optionalKey(Schema.Struct({fields:Schema.optionalKey(Schema.Record(Key,Flags))}))
const Column=Schema.Struct({
  name:Key,ty:Type,
  value:Schema.Struct({
    kind:Schema.Literals(["field","aggregate","computed"]),
    path:Schema.optionalKey(Schema.Struct({property:Key,hops:Schema.optionalKey(Schema.Array(Key))})),
  }),
})
const decodeView=Schema.decodeUnknownSync(Schema.Struct({
  viewId:Schema.String,from:Schema.String,access:Schema.NonEmptyString,
  defaultLimit:Schema.Int,maxLimit:Schema.Int,
  select:Schema.Array(Column).check(Schema.isMinLength(1)),
  presentation:Presentation,
}))
const decodeObject=Schema.decodeUnknownSync(Schema.Struct({
  name:Schema.String,scope:Schema.Array(Schema.String),
  properties:Schema.Record(Key,Schema.Unknown),
  presentation:Presentation,
}))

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

function visible(presentation:typeof Presentation.Type|undefined,field:string) {
  const flags=presentation?.fields?.[field]
  return !flags?.hidden && !flags?.technical
}

function columnsFor(page:ViewPage,owner:Owner,artifacts:Artifacts,id:string) {
  const extensions=(artifact:Artifacts[number])=>artifact.payload.extensions?.["norn.v2/1.0.0"]
  const sources=artifacts.filter(artifact=>artifact.artifactId===page.source+".entity")
  const entity=sources[0]
  if (!entity || sources.length!==1 || entity.payload.objectType?.name!==page.source ||
      !entity.scope?.orgId || !entity.scope.environmentId) throw Error("Missing installed page source")
  const object=decodeObject(extensions(entity)?.object)
  if (object.name!==page.source || !isDeepStrictEqual(object.scope,["org","environment"]))
    throw Error("Invalid widget owner scope")
  const entries=artifacts.flatMap(artifact=>(extensions(artifact)?.views ?? [])
    .filter(row=>row.viewId===id).map(row=>({artifact,row})))
  if (entries.length!==1 || entries[0]?.artifact!==entity) throw Error("Missing or ambiguous installed view "+id)
  const view=decodeView(entries[0].row)
  if (view.from!==page.source || view.defaultLimit<1 || view.defaultLimit>view.maxLimit)
    throw Error("Invalid view owner or result bound")
  const policies=artifacts.filter(row=>row.artifactId===view.access+".policy")
  const policy=policies[0]
  if (!policy || policies.length!==1 || !isDeepStrictEqual(entity.scope,policy.scope))
    throw Error("Missing or ambiguous view policy")
  const access=extensions(policy)?.access
  if (access?.policyId!==view.access || !Array.isArray(access.roles) || !access.roles.length ||
      access.roles.some(role=>typeof role!=="string" || !role || (owner.roles && !owner.roles.includes(role))))
    throw Error("The view has no matching installed access policy")
  const columns=new Map<string,typeof Scalar.Type>()
  const seen=new Set<string>()
  for (const {name,ty,value} of view.select) {
    if (seen.has(name)) throw Error("Duplicate view column")
    seen.add(name)
    if (!visible(view.presentation,name)) continue
    const path=value.path
    if (value.kind==="field" && !path) throw Error("Missing field path")
    if (path && !path.hops?.length && (!Object.hasOwn(object.properties,path.property) || !visible(object.presentation,path.property))) continue
    columns.set(name,ty.kind==="option" ? ty.inner.kind : ty.kind)
  }
  return columns
}

function validateWidget(widget:ViewWidget,columns:ReturnType<typeof columnsFor>) {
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
  const views=new Map<string,ReturnType<typeof columnsFor>>()
  for (const widget of projection.widgets) {
    const columns=views.get(widget.view) ?? columnsFor(projection,owner,artifacts,widget.view)
    views.set(widget.view,columns)
    validateWidget(widget,columns)
  }
  const result=admitDefinition(dir,"view-page","studio","admit_view_page","ViewPage", {
    page:id,title,source,definition,content:hash(projection),
    widgets:projection.widgets.map(widget=>({kind:widget.kind,view:widget.view,schema:hash(widget)})),
  })
  return {projection,receipt:result.receipt,policy:result.policy,laws:result.laws}
}

export function admitViewPage(dir:string,owner:Source & {id:string},domain:string,code:string,
  artifacts:Artifacts,definition:string) {
  const {id,title,accent,blocks,imports}=boundPage(code,domain,owner.namespace,owner.source,owner.file)
  const objectType=`${owner.namespace}.${owner.source}` as const
  const widgets=blocks.map(block=>widgetCall(block,imports))
  const page=Norn.page({id,title,accent,source:{kind:"object",objectType},view:widgets})
  const projection=validateViewPage({id,title,accent,source:page.source,widgets,definition},owner)
  return admitWidgetLayout(dir,owner,projection,artifacts)
}
