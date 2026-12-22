import * as Schema from "effect/Schema"
import { decodeStrict, type Blueprint, type DraftDeclaration, type DraftDomain, type DraftObject, type DraftType } from "../exact/studio-schema.ts"
import { expressionSource, formatExpression, type Expression, type ExpressionScope } from "../exact/expression.ts"
import { choice, entry, fieldValue, type Form, type Values } from "./studio-form.ts"
import { domainSource, expressionField, objectSource } from "./studio-declarations.ts"

export const viewKinds=["view","metric","report"]
export const aggregates=["count","sum","avg","min","max"] as const
const grains=["none","day","week","month","quarter","year"] as const
const widgetKinds=["stat","chart","table"] as const
const limitMax=10000
const key=Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_]*$/))
const keyRule="Start the key with a lowercase letter. Use lowercase letters, digits and underscores."
const requireKey=(id:string)=>{ if (!Schema.is(key)(id)) throw Error(keyRule) }
const path=Schema.String.check(Schema.isPattern(/^[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)?$/))
const label=Schema.String.check(Schema.isMaxLength(120))
const column=Schema.Struct({
  name:key,
  measure:Schema.Literals(["value","expression",...aggregates]),
  field:Schema.optional(path),
  expression:Schema.optional(Schema.JsonObject),
  label:Schema.optional(label),
})
const view=Schema.Struct({
  from:Schema.String,
  where:Schema.optional(Schema.JsonObject),
  groupBy:Schema.Array(key),
  columns:Schema.Array(column),
  orderBy:Schema.Array(Schema.Struct({column:key,direction:Schema.Literals(["asc","desc"])})),
  limit:Schema.optional(Schema.Struct({default:Schema.Number,max:Schema.Number})),
  title:Schema.optional(label),
  description:Schema.optional(Schema.String.check(Schema.isMaxLength(240))),
})
const metric=Schema.Struct({
  view:key,
  column:key,
  label,
  unit:Schema.optional(Schema.String.check(Schema.isMaxLength(24))),
  grain:Schema.Literals(grains),
  time:Schema.optional(key),
  freshness:Schema.optional(Schema.Number),
})
const widget=Schema.Struct({
  kind:Schema.Literals(widgetKinds),
  source:Schema.Struct({kind:Schema.Literals(["view","metric"]),id:key}),
  label:Schema.optional(key),
  value:Schema.optional(key),
  columns:Schema.Array(key),
})
const report=Schema.Struct({title:label,widgets:Schema.Array(widget)})

export type ViewSpec=Schema.Schema.Type<typeof view>
export type ViewColumn=ViewSpec["columns"][number]
export type MetricSpec=Schema.Schema.Type<typeof metric>
export type ReportSpec=Schema.Schema.Type<typeof report>
export type Widget=ReportSpec["widgets"][number]

const q=JSON.stringify
const names=(text:string)=>text.split(",").map(s=>s.trim()).filter(Boolean)
const strip=(t:DraftType):DraftType=>t.kind==="named"?strip(t.inner):t
const scalar=(t:DraftType)=>["bool","int","decimal","currency","text","enum","date","instant"].includes(strip(t).kind)
const numeric=(t:DraftType)=>["int","decimal"].includes(strip(t).kind)
const orderable=(t:DraftType)=>scalar(t) || (strip(t).kind==="option" && scalar((strip(t) as {inner:DraftType}).inner))

export const viewSpec=(d:DraftDeclaration)=>decodeStrict(view,d.spec)
export const metricSpec=(d:DraftDeclaration)=>decodeStrict(metric,d.spec)
export const reportSpec=(d:DraftDeclaration)=>decodeStrict(report,d.spec)

export function source(d:DraftDomain,name:string) {
  const object=d.objects.find(o=>o.name===name)
  if (!object) throw Error("Choose an object of "+d.namespace+" to read from.")
  return object
}
function status(d:DraftDomain,o:DraftObject):DraftType|undefined {
  const lifecycle=d.declarations.find(x=>x.kind==="lifecycle" && x.owner===o.name)
  const states=(lifecycle?.spec.states as string[]|undefined) ?? o.lifecycle?.states
  return states ? {kind:"enum",values:states} : undefined
}
export function properties(d:DraftDomain,o:DraftObject) {
  const rows=o.fields.map(f=>({name:f.name,type:f.type}))
  const state=status(d,o)
  if (state && !rows.some(r=>r.name==="status")) rows.push({name:"status",type:state})
  return rows
}
export function rowScope(d:DraftDomain,o:DraftObject):ExpressionScope {
  const scope:ExpressionScope=Object.create(null)
  for (const p of properties(d,o)) scope["row."+p.name]={type:p.type,source:"row."+p.name}
  for (const link of o.links) {
    if (link.cardinality!=="one") continue
    const target=d.objects.find(x=>d.namespace+"."+x.name===link.target || x.name===link.target)
    if (target) for (const p of properties(d,target)) scope["row."+link.name+"."+p.name]={type:p.type,source:"row."+link.name+"."+p.name}
  }
  return scope
}
function columnType(d:DraftDomain,o:DraftObject,c:ViewColumn):DraftType {
  const scope=rowScope(d,o)
  if (c.measure==="count") return {kind:"int",lo:0,hi:Number.MAX_SAFE_INTEGER}
  if (c.measure==="expression") {
    if (!c.expression) throw Error(c.name+" · Enter an expression.")
    expressionSource(c.expression as Expression,scope)
    return {kind:"text",maxBytes:256}
  }
  const field=c.field ?? ""
  const found=scope["row."+field]
  if (!found) throw Error(c.name+" · Choose a field of "+o.name+".")
  if (c.measure==="value") {
    if (!scalar(found.type)) throw Error(c.name+" · "+field+" is not a single value a view can show.")
    return found.type
  }
  if (field.includes(".")) throw Error(c.name+" · Aggregate a field stored on "+o.name+", not on a linked record.")
  if ((c.measure==="sum" || c.measure==="avg") && !numeric(found.type)) throw Error(c.name+" · "+c.measure+" needs a whole-number or decimal field.")
  if (!orderable(found.type)) throw Error(c.name+" · "+c.measure+" needs a stored single value.")
  return found.type
}
export function checkView(d:DraftDomain,spec:ViewSpec) {
  const o=source(d,spec.from)
  const scope=rowScope(d,o)
  if (spec.where) expressionSource(spec.where as Expression,scope)
  const fields=new Map(properties(d,o).map(p=>[p.name,p.type]))
  if (new Set(spec.groupBy).size!==spec.groupBy.length) throw Error("Group by each field once.")
  for (const g of spec.groupBy) if (!fields.has(g) || !scalar(fields.get(g)!)) throw Error("Group by a stored single-value field of "+o.name+"; "+g+" is not one.")
  if (!spec.columns.length) throw Error("Add at least one column.")
  if (new Set(spec.columns.map(c=>c.name)).size!==spec.columns.length) throw Error("Give each column its own name.")
  const types=new Map(spec.columns.map(c=>[c.name,columnType(d,o,c)]))
  const measured=spec.columns.filter(c=>(aggregates as readonly string[]).includes(c.measure))
  if (!spec.groupBy.length && measured.length && measured.length!==spec.columns.length)
    throw Error("Without grouping, show either every record or only totals. Group by a field to mix them.")
  if (spec.groupBy.length) for (const c of spec.columns) {
    if (c.measure==="value" && !spec.groupBy.includes(c.field ?? "")) throw Error(c.name+" · With grouping, show a grouped field or a total.")
    if (c.measure==="expression") throw Error(c.name+" · With grouping, computed columns are not available. Show a grouped field or a total.")
  }
  for (const o of spec.orderBy) if (!types.has(o.column)) throw Error("Sort by a column of this view; "+o.column+" is not one.")
  if (new Set(spec.orderBy.map(o=>o.column)).size!==spec.orderBy.length) throw Error("Sort by each column once.")
  if (spec.limit) {
    const {default:first,max}=spec.limit
    if (!Number.isSafeInteger(first) || !Number.isSafeInteger(max) || first<1 || first>max || max>limitMax)
      throw Error("Choose a page size of at least 1, no more than the maximum, and a maximum up to "+limitMax+".")
  }
  return {object:o,types}
}

const words:Record<string,string>={count:"count of",sum:"total",avg:"average",min:"lowest",max:"highest"}
function plain(tree:Expression) {
  const text=formatExpression(tree)
  if (!text.startsWith("(") || !text.endsWith(")")) return text
  let depth=0
  for (const [i,mark] of [...text].entries()) {
    if (mark==="(") depth++
    else if (mark===")" && --depth===0 && i<text.length-1) return text
  }
  return text.slice(1,-1)
}
function formula(...args:Parameters<typeof expressionField>) {
  const [f,key,,,tree]=args
  const parse=expressionField(...args)
  if (tree) f.panel.fields.find(x=>x.key===key)!.value=plain(tree)
  return parse
}
export function columnMeaning(c:ViewColumn) {
  if (c.measure==="count") return "count of records"
  if (c.measure==="expression") return c.expression ? plain(c.expression as Expression) : "…"
  return c.measure==="value" ? c.field : words[c.measure]+" "+c.field
}
export function columnPhrase(c:ViewColumn) {
  const meaning=columnMeaning(c)
  return meaning===c.name ? c.name : c.name+" ("+meaning+")"
}
export function viewSentence(spec:ViewSpec) {
  const parts=["From "+spec.from]
  parts.push(spec.where ? "where "+plain(spec.where as Expression) : "every record")
  if (spec.groupBy.length) parts.push("grouped by "+spec.groupBy.join(", "))
  parts.push("showing "+(spec.columns.length ? spec.columns.map(columnPhrase).join(", ") : "no columns yet"))
  if (spec.orderBy.length) parts.push("sorted by "+spec.orderBy.map(o=>o.column+(o.direction==="desc"?" descending":"")).join(", "))
  if (spec.limit) parts.push(spec.limit.default+" rows per page, up to "+spec.limit.max)
  return parts.join(", ")+"."
}
export function metricSentence(spec:MetricSpec) {
  const parts=[spec.label+" measures "+spec.column+" of "+spec.view]
  if (spec.unit) parts.push("in "+spec.unit)
  if (spec.grain!=="none") parts.push("by "+spec.grain+(spec.time ? " of "+spec.time : ""))
  if (spec.freshness) parts.push("refreshed within "+spec.freshness+" minutes")
  return parts.join(", ")+"."
}

function columnSource(c:ViewColumn,scope:ExpressionScope) {
  if (c.measure==="count") return "Agg.count()"
  if (c.measure==="value") return "(row) => row."+c.field
  if (c.measure==="expression") return "(row) => "+expressionSource(c.expression as Expression,scope)
  return "Agg."+c.measure+"("+q(c.field)+")"
}
export function viewBinding(d:DraftDomain,id:string) { return domainSource(d)+"_view_"+decodeStrict(key,id) }
function emitView(d:DraftDomain,id:string,spec:ViewSpec) {
  const {object}=checkView(d,spec)
  const scope=rowScope(d,object)
  const members=["id: "+q(id),"from: "+objectSource(d,object.name)]
  if (spec.where) members.push("where: (row) => "+expressionSource(spec.where as Expression,scope))
  if (spec.groupBy.length) members.push("groupBy: "+q(spec.groupBy))
  members.push("select: { "+spec.columns.map(c=>q(c.name)+": "+columnSource(c,scope)).join(", ")+" }")
  if (spec.orderBy.length) members.push("orderBy: "+q(spec.orderBy.map(o=>o.direction==="desc" ? o : {column:o.column})))
  if (spec.limit) members.push("limit: "+q(spec.limit))
  return "export const "+viewBinding(d,id)+" = Norn.view("+domainSource(d)+", { "+members.join(", ")+" })"
}
export function findView(d:DraftDomain,id:string) {
  const found=d.declarations.find(x=>x.kind==="view" && x.id===id)
  if (!found) throw Error("Choose a view of "+d.namespace+"; "+id+" is not one.")
  return viewSpec(found)
}
export function timeFields(d:DraftDomain,view:string) {
  return properties(d,source(d,findView(d,view).from)).filter(p=>["date","instant"].includes(strip(p.type).kind)).map(p=>p.name)
}
export function metricView(d:DraftDomain,spec:MetricSpec):ViewSpec {
  const base=findView(d,spec.view)
  const c=base.columns.find(x=>x.name===spec.column)
  if (!c || !(aggregates as readonly string[]).includes(c.measure)) throw Error(spec.label+" · Measure a total column of "+spec.view+".")
  const o=source(d,base.from)
  if (spec.grain!=="none") {
    if (!timeFields(d,spec.view).includes(spec.time ?? "")) throw Error(spec.label+" · Choose a date or time field of "+o.name+" for the time grain.")
  }
  if (spec.freshness!==undefined && (!Number.isSafeInteger(spec.freshness) || spec.freshness<1 || spec.freshness>10080))
    throw Error(spec.label+" · Choose a freshness between 1 and 10080 minutes.")
  const keys=base.columns.filter(x=>x.measure==="value" && base.groupBy.includes(x.field ?? ""))
  const columns=[...keys,{...c,label:spec.label}]
  return {from:base.from,...(base.where ? {where:base.where} : {}),groupBy:base.groupBy,columns,
    orderBy:base.orderBy.filter(o=>columns.some(x=>x.name===o.column)),...(base.limit ? {limit:base.limit} : {}),title:spec.label}
}
export function widgetColumns(d:DraftDomain,w:Widget) {
  if (w.source.kind==="metric") {
    const m=d.declarations.find(x=>x.kind==="metric" && x.id===w.source.id)
    if (!m) throw Error("Choose a metric of "+d.namespace+"; "+w.source.id+" is not one.")
    return {view:w.source.id,spec:metricView(d,metricSpec(m))}
  }
  return {view:w.source.id,spec:findView(d,w.source.id)}
}
export function checkWidget(d:DraftDomain,w:Widget) {
  const {spec}=widgetColumns(d,w)
  const {types}=checkView(d,spec)
  const has=(name:string|undefined)=>!!name && types.has(name)
  if (w.kind==="stat") {
    if (!w.columns.length || !w.columns.every(has)) throw Error("Choose the columns this tile shows.")
  }
  if (w.kind==="chart") {
    if (!has(w.label) || !has(w.value)) throw Error("Choose a label column and a value column for this chart.")
    if (!numeric(types.get(w.value!)!)) throw Error("Chart a whole-number or decimal column; "+w.value+" is not one.")
  }
  if (w.kind==="table" && w.columns.length && !w.columns.every(has)) throw Error("Choose table columns from the bound source.")
  return spec
}
export function checkReport(d:DraftDomain,spec:ReportSpec) {
  for (const w of spec.widgets) checkWidget(d,w)
  return spec
}

export function viewDeclarationSource(d:DraftDomain,decl:DraftDeclaration) {
  const id=decodeStrict(key,decl.id)
  if (decl.kind==="view") return emitView(d,id,viewSpec(decl))
  if (decl.kind==="metric") {
    if (d.declarations.some(x=>x.kind==="view" && x.id===id)) throw Error("Give metric "+id+" a key no view uses.")
    return emitView(d,id,metricView(d,metricSpec(decl)))
  }
  checkReport(d,reportSpec(decl))
  return ""
}

export function drillLabel(spec:ViewSpec,row:Record<string,unknown>) {
  const parts=spec.groupBy.flatMap(g=>{
    const c=spec.columns.find(x=>x.measure==="value" && x.field===g)
    return c && Object.hasOwn(row,c.name) ? [g+" "+String(row[c.name] ?? "—")] : []
  })
  return [spec.from,...parts].join(" · ")
}
export function drillFilter(d:DraftDomain,spec:ViewSpec,row:Record<string,unknown>) {
  const parts:string[]=[]
  if (spec.where) parts.push(formatExpression(spec.where as Expression))
  for (const g of spec.groupBy) {
    const c=spec.columns.find(x=>x.measure==="value" && x.field===g)
    if (c && Object.hasOwn(row,c.name)) parts.push("row."+g+" == "+q(row[c.name]))
  }
  return {object:d.namespace+"."+spec.from,filter:parts.join(" && ")}
}

export function published(project:Blueprint|undefined,d:DraftDomain,kind:string,id:string) {
  return project?.domains?.find(x=>x.namespace===d.namespace)?.declarations.find(x=>x.kind===kind && x.id===id)
}
export function itemFor(d:DraftDomain,kind:string,id:string) { return d.namespace+"/"+kind+"/"+id }

export function saveSpec(d:DraftDomain,kind:string,current:DraftDeclaration|undefined,id:string,owner:string|undefined,spec:object,check:(next:DraftDeclaration)=>void) {
  requireKey(id)
  if (d.declarations.some(x=>x!==current && x.kind===kind && x.id===id)) throw Error("Choose a different key for "+kind+" "+id+".")
  const next:DraftDeclaration={kind,id,...(owner ? {owner} : {}),spec:decodeStrict(Schema.JsonObject,spec)}
  check(next)
  if (current) d.declarations.splice(d.declarations.indexOf(current),1,next)
  else d.declarations.push(next)
  return next
}

export function undoControls(f:Form,d:DraftDomain,kind:string,current:DraftDeclaration,base:Blueprint|undefined,unused:()=>void=()=>{}) {
  const before=published(base,d,kind,current.id)
  if (before && JSON.stringify(before)===JSON.stringify(current)) return
  f.action("undo",before ? "Undo changes" : "Undo add",()=>{
    const at=d.declarations.indexOf(current)
    if (!before) unused()
    if (before) d.declarations.splice(at,1,structuredClone(before))
    else d.declarations.splice(at,1)
    return {item:before ? itemFor(d,kind,current.id) : d.namespace,message:before ? "Restored the published "+kind+"." : "Removed the unpublished "+kind+"."}
  },"quiet")
}

export function columnForm(f:Form,d:DraftDomain,decl:DraftDeclaration,index:string) {
  const spec=viewSpec(decl)
  const o=source(d,spec.from)
  const scope=rowScope(d,o)
  const adding=index==="+" || index==="computed"
  const pos=adding ? spec.columns.length : Number(index)
  const old=spec.columns[pos]
  if (!old && !adding) throw Error("Choose a column of this view.")
  const base=itemFor(d,"view",decl.id)
  f.heading(old?.name ?? "New column",decl.id+" · "+(old ? columnPhrase(old) : "Choose what this column shows."))
  const computed=index==="computed" || old?.measure==="expression"
  const fields=Object.keys(scope).map(k=>k.slice(4))
  if (!computed) {
    f.select("measure","Shows",[choice("value","Field value"),choice("count","Count of records"),choice("sum","Total"),choice("avg","Average"),
      choice("min","Lowest"),choice("max","Highest")],old?.measure ?? "value")
    f.select("field","Field",[choice("","None"),...fields.map(name=>choice(name,name.includes(".") ? name.replace("."," → ") : name))],old?.field ?? "","A count of records does not need a field.")
  }
  const parse=computed ? formula(f,"expression","Computed value",scope,old?.expression as Expression|undefined) : undefined
  f.field("name","Column name",old?.name ?? "",[],computed ? "" : "Leave blank to name it after the field.")
  f.field("label","Label",old?.label ?? "",[],"Optional display label")
  const save=(next:ViewSpec)=>{
    saveSpec(d,"view",decl,decl.id,decl.owner,next,x=>checkView(d,viewSpec(x)))
    return {item:base}
  }
  f.action("save",old ? "Save column" : "Add column",v=>{
    const measure=computed ? "expression" : fieldValue(v,"measure") as ViewColumn["measure"]
    if (measure!=="count" && measure!=="expression" && !v.field) throw Error("Choose the field this column reads.")
    const stem=(v.field ?? "").replace(".","_")
    const name=fieldValue(v,"name") || (measure==="count" ? "count" : measure==="value" ? stem : measure==="expression" ? "" : stem+"_"+measure)
    if (!name) throw Error("Name this column.")
    requireKey(name)
    const next:ViewColumn={name,measure,
      ...(measure!=="count" && measure!=="expression" && v.field ? {field:v.field} : {}),
      ...(parse ? {expression:parse(v)} : {}),
      ...(v.label ? {label:v.label} : {})}
    const columns=[...spec.columns]
    columns.splice(pos,old ? 1 : 0,decodeStrict(column,next))
    const renamed=old && old.name!==next.name
    return save({...spec,columns,orderBy:renamed ? spec.orderBy.map(x=>x.column===old.name ? {...x,column:next.name} : x) : spec.orderBy})
  })
  if (old) {
    for (const [command,offset] of [["up",-1],["down",1]] as const) if (spec.columns[pos+offset]) f.action(command,offset<0 ? "Move up" : "Move down",()=>{
      const columns=[...spec.columns]
      columns.splice(pos,1)
      columns.splice(pos+offset,0,old)
      save({...spec,columns})
      return {item:base+"/column/"+(pos+offset)}
    },"quiet")
    f.action("remove","Remove column",()=>save({...spec,columns:spec.columns.filter(c=>c!==old),orderBy:spec.orderBy.filter(x=>x.column!==old.name)}),"danger")
  }
}

export function viewFields(f:Form,d:DraftDomain,spec:ViewSpec|undefined,objectName:string|undefined) {
  const o=d.objects.find(x=>x.name===(spec?.from ?? objectName)) ?? d.objects[0]
  if (!o) throw Error("Add an object to "+d.namespace+" before adding a view.")
  f.select("from","From",d.objects.map(x=>choice(x.name,x.title || x.name)),o.name)
  if (!spec) return (v:Values):ViewSpec=>({from:fieldValue(v,"from"),groupBy:[],columns:[],orderBy:[]})
  const groupable=properties(d,o).filter(p=>scalar(p.type)).map(p=>p.name)
  const parse=formula(f,"where","Filtered by",rowScope(d,o),spec.where as Expression|undefined,{kind:"bool"})
  f.panel.fields.at(-1)!.hint="Optional. Keeps only the records that match."
  f.chips("groupBy","Grouped by",groupable.map(name=>choice(name)),spec.groupBy,"Optional. Each combination of these fields becomes one row.")
  const sorts=[choice("","None"),...spec.columns.flatMap(c=>[choice(c.name,c.name+" · ascending"),choice(c.name+" desc",c.name+" · descending")])]
  const sorted=spec.orderBy.map(x=>x.column+(x.direction==="desc" ? " desc" : ""))
  if (spec.columns.length) f.select("orderBy","Sorted by",sorts,sorted[0] ?? "")
  if (spec.columns.length>1 && sorted.length) f.select("thenBy","Then by",sorts,sorted[1] ?? "")
  f.field("limit","Rows per page",spec.limit ? String(spec.limit.default) : "",[],"Leave blank for 100")
  f.field("max","Most rows",spec.limit ? String(spec.limit.max) : "",[],"Leave blank for "+limitMax)
  f.field("title","Title",spec.title ?? "",[],"Optional")
  return (v:Values,columns:readonly ViewColumn[]):ViewSpec=>{
    const from=fieldValue(v,"from")
    const order=[v.orderBy,v.orderBy && v.thenBy,...(v.orderBy ? sorted.slice(2) : [])].filter(part=>!!part).map(part=>{
      const [name,dir]=part!.split(" ")
      return {column:name!,direction:(dir==="desc" ? "desc" : "asc") as "asc"|"desc"}
    })
    if (new Set(order.map(x=>x.column)).size!==order.length) throw Error("Sort by each column once.")
    const first=fieldValue(v,"limit"), max=fieldValue(v,"max")
    const where=fieldValue(v,"where").trim()
    return {from,...(where && from===o.name ? {where:parse(v)} : {}),groupBy:names(fieldValue(v,"groupBy")),columns,orderBy:order,
      ...(first || max ? {limit:{default:Number(first || Math.min(100,Number(max))),max:Number(max || limitMax)}} : {}),...(v.title ? {title:v.title} : {}),
      ...(spec.description ? {description:spec.description} : {})}
  }
}

export function viewRows(d:DraftDomain,decl:DraftDeclaration) {
  const spec=viewSpec(decl)
  const base=itemFor(d,"view",decl.id)
  return [...spec.columns.map((c,i)=>entry(base+"/column/"+i,c.name,columnMeaning(c)===c.name ? "" : columnMeaning(c),"Column")),entry(base+"/column/+","Add column"),...(spec.groupBy.length ? [] : [entry(base+"/column/computed","Add computed column")])]
}
