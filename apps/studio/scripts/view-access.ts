import * as Schema from "effect/Schema"
import { isDeepStrictEqual } from "node:util"
import type { load } from "./screen-admission.ts"
import type { WorkPage } from "../exact/work-pages.ts"

type Artifacts = ReturnType<typeof load>["artifacts"]
const Key=Schema.String.check(Schema.isPattern(/^[a-zA-Z][a-zA-Z0-9_-]{0,63}$/))
const Scalar=Schema.Literals(["int","decimal","quantity","bool","text","enum","currency","date","instant","duration"])
const Type=Schema.Union([Schema.Struct({kind:Scalar}),Schema.Struct({kind:Schema.Literal("option"),inner:Schema.Struct({kind:Scalar})})])
const Flags=Schema.Struct({hidden:Schema.optionalKey(Schema.Boolean),technical:Schema.optionalKey(Schema.Boolean)})
const Presentation=Schema.optionalKey(Schema.Struct({fields:Schema.optionalKey(Schema.Record(Key,Flags))}))
const Path=Schema.Struct({property:Key,hops:Schema.optionalKey(Schema.Array(Key))})
const Column=Schema.Struct({
  name:Key,ty:Type,
  value:Schema.Struct({
    kind:Schema.Literals(["field","aggregate","computed"]),rule:Schema.optionalKey(Schema.Unknown),
    path:Schema.optionalKey(Path),
  }),
})
const decodeView=Schema.decodeUnknownSync(Schema.Struct({
  viewId:Schema.String,from:Schema.String,access:Schema.NonEmptyString,
  defaultLimit:Schema.Int,maxLimit:Schema.Int,
  joins:Schema.optionalKey(Schema.Array(Schema.Unknown)),
  groupBy:Schema.optionalKey(Schema.Array(Key)),filter:Schema.optionalKey(Schema.Unknown),
  select:Schema.Array(Column).check(Schema.isMinLength(1)),
  presentation:Presentation,
}))
const decodeObject=Schema.decodeUnknownSync(Schema.Struct({
  name:Schema.String,scope:Schema.Array(Schema.String),
  unique:Schema.optionalKey(Schema.Array(Schema.Array(Key))),
  markings:Schema.optionalKey(Schema.Array(Schema.String)),
  properties:Schema.Record(Key,Schema.Struct({markings:Schema.optionalKey(Schema.Array(Schema.String))})),
  presentation:Presentation,
}))

const readScope=Schema.decodeUnknownOption(Schema.Struct({orgId:Schema.NonEmptyString,environmentId:Schema.NonEmptyString}),
  {onExcessProperty:"error"})
const Read=Schema.decodeUnknownSync(Schema.Struct({path:Path}))
const Holder=Schema.Struct({anyOf:Schema.Array(Schema.NonEmptyString).check(Schema.isMinLength(1))})
const Role=Schema.Struct({role:Holder})
const Marking=Schema.Struct({marking:Holder})
const decodeGrant=Schema.decodeUnknownSync(Schema.Struct({
  ruleId:Schema.String,actions:Schema.Array(Schema.String),resourceType:Schema.String,
  allOf:Schema.Union([Schema.Tuple([Role]),Schema.Tuple([Role,Marking])]),
  scope:Schema.Struct({dimensions:Schema.Tuple([Schema.Literal("org"),Schema.Literal("environment")])}),
}),{onExcessProperty:"error"})
const decodePolicy=Schema.decodeUnknownSync(Schema.Struct({
  policyId:Schema.String, rules:Schema.Array(Schema.Unknown),
}))

function requiredReads(value:unknown) {
  const paths:(typeof Path.Type)[]=[]
  const visit=(node:unknown) => {
    if (!node || typeof node!=="object") return
    if ("kind" in node && (node.kind==="read" || node.kind==="exists")) paths.push(Read(node).path)
    else for (const child of Object.values(node)) visit(child)
  }
  visit(value)
  return paths
}

function audience(policy:Artifacts[number],id:string,source:string,roles:readonly string[]|undefined) {
  const access=policy.payload.extensions?.["norn.v2/1.0.0"]?.access
  const {policyId,rules}=decodePolicy(policy.payload)
  if (access?.policyId!==id || policyId!==id) throw Error("The view has no matching installed access policy")
  const readers=new Set<string>()
  const reveal=new Map<string,Set<string>>()
  for (const rule of rules) {
    let grant
    try { grant=decodeGrant(rule) }
    catch { continue }
    const {actions,resourceType,allOf}=grant
    if (actions.length!==1) continue
    const names=allOf[0].role.anyOf
    if (actions[0]==="norn.read" && resourceType===source && allOf.length===1) {
      for (const name of names) readers.add(name)
    }
    if (actions[0]==="norn.reveal" && resourceType==="norn.Marking" && allOf.length===2) {
      for (const marking of allOf[1].marking.anyOf) {
        const holders=reveal.get(marking) ?? new Set<string>()
        for (const name of names) holders.add(name)
        reveal.set(marking,holders)
      }
    }
  }
  if (!readers.size || (roles && ![...readers].every(role=>roles.includes(role))))
    throw Error("The view has no matching installed access policy")
  return {readers,reveal}
}

export function projectWidgets(page:WorkPage,allowed:(view:string)=>boolean):WorkPage {
  if (!page.widgets) return page
  const {widgets,...rest}=page
  const visible=widgets.filter(widget=>allowed(widget.view))
  return visible.length ? {...rest,widgets:visible} : rest
}

function visible(presentation:typeof Presentation.Type|undefined,field:string) {
  const flags=presentation?.fields?.[field]
  return !flags?.hidden && !flags?.technical
}

export function installedView(artifacts:Artifacts,source:string,id:string,roles?:readonly string[]) {
  const extensions=(artifact:Artifacts[number])=>artifact.payload.extensions?.["norn.v2/1.0.0"]
  const sources=artifacts.filter(artifact=>artifact.artifactId===source+".entity")
  const entity=sources[0]
  if (!entity || sources.length!==1 || entity.payload.objectType?.name!==source ||
      readScope(entity.scope)._tag==="None") throw Error("Missing installed page source")
  const object=decodeObject(extensions(entity)?.object)
  if (object.name!==source || !isDeepStrictEqual(object.scope,["org","environment"]))
    throw Error("Invalid widget owner scope")
  const entries=artifacts.flatMap(artifact=>(extensions(artifact)?.views ?? [])
    .filter(row=>row.viewId===id).map(row=>({artifact,row})))
  if (entries.length!==1 || entries[0]?.artifact!==entity) throw Error("Missing or ambiguous installed view "+id)
  const view=decodeView(entries[0].row)
  if (view.from!==source || view.defaultLimit<1 || view.defaultLimit>view.maxLimit || view.maxLimit>10_000)
    throw Error("Invalid view owner or result bound")
  const policies=artifacts.filter(row=>row.artifactId===view.access+".policy")
  const policy=policies[0]
  if (!policy || policies.length!==1 || !isDeepStrictEqual(entity.scope,policy.scope))
    throw Error("Missing or ambiguous view policy")
  const {readers,reveal}=audience(policy,view.access,source,roles)
  if (view.joins?.length) throw Error("The installed reader cannot project linked columns")
  const required=new Set(object.markings)
  const requireProperty=(path:typeof Path.Type) => {
    const field=object.properties[path.property]
    if (path.hops?.length || !Object.hasOwn(object.properties,path.property) || !field)
      throw Error("Unknown or linked view source")
    for (const mark of field.markings ?? []) required.add(mark)
    return visible(object.presentation,path.property)
  }
  for(const components of object.unique ?? []) {
    for(const property of components) requireProperty({property})
  }
  for(const key of view.groupBy ?? []) requireProperty({property:key})
  for(const path of requiredReads(view.filter)) requireProperty(path)
  const columns=new Map<string,typeof Scalar.Type>()
  const seen=new Set<string>()
  for (const {name,ty,value} of view.select) {
    if (seen.has(name)) throw Error("Duplicate view column")
    seen.add(name)
    if (value.kind==="field" && !value.path) throw Error("Missing field path")
    if (value.kind==="computed" && !value.rule) throw Error("Missing view computation")
    const paths=value.path ? [value.path] : requiredReads(value.rule)
    const shown=paths.map(requireProperty)
    if (!visible(view.presentation,name) || shown.includes(false)) continue
    columns.set(name,ty.kind==="option" ? ty.inner.kind : ty.kind)
  }
  const permits=(assigned:readonly string[]) => assigned.some(role=>readers.has(role))
    && [...required].every(mark=>assigned.some(role=>reveal.get(mark)?.has(role)))
  return {columns,permits}
}
