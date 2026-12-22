import type { DraftDeclaration, DraftDomain } from "../exact/studio-schema.ts"
import type { ViewResult } from "../exact/studio-view.ts"
import { choice, entry, fieldValue, type Context, type Form } from "./studio-form.ts"
import {
  aggregates, checkReport, checkView, checkWidget, columnForm, itemFor, metricSentence, metricSpec, metricView, reportSpec, saveSpec,
  source, timeFields, undoControls, viewFields, viewRows, viewSentence, viewSpec, widgetColumns, type MetricSpec, type ReportSpec, type ViewSpec, type Widget,
} from "./studio-view-builder.ts"
import { readDraftViews, recall, remember, resultFor, type Shape } from "./studio-view-preview.ts"

const grainChoices = [choice("none","No time grain"),choice("day","Day"),choice("week","Week"),choice("month","Month"),choice("quarter","Quarter"),choice("year","Year")]
const widgetChoices = [choice("stat","Stat tile"),choice("chart","Bar chart"),choice("table","Table")]
const list = (text:string) => text.split(",").map(s => s.trim()).filter(Boolean)

const unitOf = (m:MetricSpec) => m.unit ? {unit:{column:m.column,text:m.unit}} : {}

export const viewAdds = (ns:string) => [entry(ns+"/view/+","Add view"),entry(ns+"/metric/+","Add metric"),entry(ns+"/report/+","Add report page")]
export function viewItems(d:DraftDomain) {
  const ns = d.namespace
  const of = (kind:string) => d.declarations.filter(x => x.kind === kind)
  return [
    ...of("view").map(x => entry(ns+"/view/"+x.id,x.id,String(x.spec.from ?? ""),"View")),
    ...of("metric").map(x => entry(ns+"/metric/"+x.id,String(x.spec.label ?? x.id),x.id,"Metric")),
    ...of("report").map(x => entry(ns+"/report/"+x.id,String(x.spec.title ?? x.id),x.id,"Report page")),
  ]
}

function find(d:DraftDomain,kind:string,id:string) {
  const found = d.declarations.find(x => x.kind === kind && x.id === id)
  if (!found && id !== "+") throw Error("Choose an existing "+kind+".")
  return found
}

function sampleField(f:Form,d:DraftDomain,current:string) {
  const scenarios = d.declarations.filter(x => x.kind === "scenario")
  f.select("sample","Sample data",[choice("","Empty draft cell"),...scenarios.map(x => choice(x.id,"Scenario · "+x.id))],
    scenarios.some(x => x.id === current) ? current : "")
}

function previewAction(f:Form,ctx:Context,d:DraftDomain,key:string,views:string[]) {
  f.action("preview","Preview",async values => {
    const sample = fieldValue(values,"sample")
    const scenario = sample ? d.declarations.find(x => x.kind === "scenario" && x.id === sample) : undefined
    if (sample && !scenario) throw Error("Choose a saved scenario for sample data.")
    try {
      const {seeded,results} = await readDraftViews(ctx.project,d,views,scenario)
      remember(key,ctx.project,sample,results)
      return {readOnly:true,message:seeded ? "Previewed after "+seeded+" sample actions." : "Previewed on an empty draft cell."}
    } catch (error) {
      const message = (error instanceof Error ? error.message : String(error)).slice(0,600)
      remember(key,ctx.project,sample,new Map(views.map(id => [id,{ok:false as const,code:"draft.refused",message}])))
      return {readOnly:true,message:"The draft cell refused this preview."}
    }
  },"quiet")
}

function results(f:Form,ctx:Context,key:string,items:{shape:Shape;view:string;spec:ViewSpec}[]) {
  const seen = recall(key,ctx.project)
  const out:ViewResult[] = items.map(({shape,view,spec}) => resultFor(shape,spec,seen?.results.get(view),!!seen?.stale,seen?.sample ?? ""))
  f.panel.results = out
  return seen?.sample ?? ""
}

function viewEditor(f:Form,ctx:Context,d:DraftDomain,id:string,parts:string[]) {
  const current = find(d,"view",id)
  if (current && parts[0] === "column") {
    f.panel.starters = viewRows(d,current)
    return columnForm(f,d,current,parts[1] ?? "+")
  }
  const spec = current ? viewSpec(current) : undefined
  f.heading(current?.id ?? "New view",spec ? viewSentence(spec) : "Choose the records this view reads. You add columns, grouping and sorting next.")
  if (!current) f.field("id","Stable key")
  const read = viewFields(f,d,spec,undefined)
  const key = ctx.editor.id+"/"+itemFor(d,"view",id)
  if (current) {
    f.panel.starters = viewRows(d,current)
    const sample = results(f,ctx,key,[{shape:{kind:"view",title:current.id},view:current.id,spec:spec!}])
    sampleField(f,d,sample)
  }
  f.action("save",current ? "Save view" : "Add view",values => {
    const next = read(values,spec?.columns ?? [])
    const saved = saveSpec(d,"view",current,current?.id ?? fieldValue(values,"id"),next.from,next,x => {
      const s = viewSpec(x)
      if (s.columns.length) checkView(d,s)
      else source(d,s.from)
    })
    return {item:itemFor(d,"view",saved.id),message:viewSentence(viewSpec(saved))}
  })
  if (!current) return
  if (spec!.columns.length) previewAction(f,ctx,d,key,[current.id])
  const unused = () => {
    const users = d.declarations.filter(x => (x.kind === "metric" && x.spec.view === current.id) ||
      (x.kind === "report" && reportSpec(x).widgets.some(w => w.source.kind === "view" && w.source.id === current.id)))
    if (users.length) throw Error("Remove "+users.map(x => x.kind+" "+x.id).join(", ")+" before removing this view.")
  }
  undoControls(f,d,"view",current,ctx.published,unused)
  f.action("remove","Delete view",() => {
    unused()
    d.declarations.splice(d.declarations.indexOf(current),1)
    return {item:d.namespace,message:"View removed from the draft."}
  },"danger")
}

function metricEditor(f:Form,ctx:Context,d:DraftDomain,id:string) {
  const current = find(d,"metric",id)
  const spec = current ? metricSpec(current) : undefined
  const views = d.declarations.filter(x => x.kind === "view")
  const measures = views.flatMap(v => viewSpec(v).columns.filter(c => (aggregates as readonly string[]).includes(c.measure)).map(c => choice(v.id+"/"+c.name,v.id+" · "+c.name)))
  if (!measures.length) {
    f.heading("New metric","Add a view with a total, count or average column first. A metric measures one of those columns.")
    return
  }
  f.heading(current?.id ?? "New metric",spec ? metricSentence(spec) : "Declare a measure once and reuse it on report pages.")
  if (!current) f.field("id","Stable key")
  f.select("measure","Measures",measures,spec ? spec.view+"/"+spec.column : undefined)
  f.field("label","Label",spec?.label ?? "")
  f.field("unit","Unit",spec?.unit ?? "",[],"Optional, for example EGP or items")
  const times = spec ? timeFields(d,spec.view) : []
  if (times.length) {
    f.select("grain","Time grain",grainChoices,spec!.grain,"Draft only. The published model does not keep or enforce this yet.")
    f.select("time","Time field",times.map(name => choice(name,name)),spec!.time ?? times[0]!)
  }
  if (spec) f.field("freshness","Fresh within (minutes)",spec.freshness ? String(spec.freshness) : "",[],"Draft only. The published model does not keep or enforce this yet.")
  const key = ctx.editor.id+"/"+itemFor(d,"metric",id)
  if (current) {
    const sample = results(f,ctx,key,[{shape:{kind:"stat",title:spec!.label,columns:[spec!.column],...unitOf(spec!)},view:current.id,spec:metricView(d,spec!)}])
    sampleField(f,d,sample)
  }
  f.action("save",current ? "Save metric" : "Add metric",values => {
    const [view,column] = fieldValue(values,"measure").split("/")
    const grain = (values.grain ?? "none") as MetricSpec["grain"]
    const next:MetricSpec = {view:view!,column:column!,label:fieldValue(values,"label") || column!,grain,
      ...(values.unit ? {unit:values.unit} : {}),...(grain !== "none" && values.time ? {time:values.time} : {}),...(values.freshness ? {freshness:Number(values.freshness)} : {})}
    const saved = saveSpec(d,"metric",current,current?.id ?? fieldValue(values,"id"),undefined,next,x => {
      if (d.declarations.some(y => y.kind === "view" && y.id === x.id)) throw Error("Give this metric a key no view uses.")
      metricView(d,metricSpec(x))
    })
    return {item:itemFor(d,"metric",saved.id),message:metricSentence(metricSpec(saved))}
  })
  if (!current) return
  previewAction(f,ctx,d,key,[current.id])
  const unused = () => {
    if (d.declarations.some(x => x.kind === "report" && reportSpec(x).widgets.some(w => w.source.kind === "metric" && w.source.id === current.id)))
      throw Error("Remove the report widgets that use this metric first.")
  }
  undoControls(f,d,"metric",current,ctx.published,unused)
  f.action("remove","Delete metric",() => {
    unused()
    d.declarations.splice(d.declarations.indexOf(current),1)
    return {item:d.namespace,message:"Metric removed from the draft."}
  },"danger")
}

function widgetDefaults(d:DraftDomain,w:Widget):Widget {
  const {columns} = widgetColumns(d,w).spec
  const measures = columns.filter(c => (aggregates as readonly string[]).includes(c.measure))
  if (w.kind === "stat") return {...w,columns:(measures.length ? measures : columns).map(c => c.name)}
  if (w.kind === "table") return w
  const value = measures[0] ?? columns.at(-1)
  const label = columns.find(c => c !== value && !measures.includes(c)) ?? columns.find(c => c !== value)
  if (!label || !value) throw Error("A chart needs a view with a label column and a number column.")
  return {...w,label:label.name,value:value.name}
}

const widgetTitle = (w:Widget) => (w.kind === "stat" ? "Stat tile" : w.kind === "chart" ? "Chart" : "Table")+" · "+w.source.id
function widgetEditor(f:Form,d:DraftDomain,current:DraftDeclaration,spec:ReportSpec,index:string) {
  const pos = index === "+" ? spec.widgets.length : Number(index)
  const old = spec.widgets[pos]
  if (!old && index !== "+") throw Error("Choose a widget of this page.")
  const base = itemFor(d,"report",current.id)
  const sources = [...d.declarations.filter(x => x.kind === "metric").map(x => choice("metric/"+x.id,"Metric · "+String(x.spec.label ?? x.id))),
    ...d.declarations.filter(x => x.kind === "view").map(x => choice("view/"+x.id,"View · "+x.id))]
  f.heading(old ? widgetTitle(old) : "New widget",current.id+" · "+(pos+1))
  f.select("widget","Widget",widgetChoices,old?.kind ?? "stat")
  f.select("source","Shows",sources,old ? old.source.kind+"/"+old.source.id : undefined)
  const names = old ? widgetColumns(d,old).spec.columns.map(c => choice(c.name)) : []
  if (old?.kind === "chart") {
    f.select("label","Label column",names,old.label)
    f.select("value","Value column",names,old.value)
  } else if (old) f.chips("columns","Columns",names,old.columns,old.kind === "table" ? "Choose none to show every column." : "Each column becomes one number.")
  const save = (widgets:Widget[]) => {
    saveSpec(d,"report",current,current.id,undefined,{...spec,widgets},x => checkReport(d,reportSpec(x)))
    return {item:base}
  }
  f.action("save",old ? "Save widget" : "Add widget",values => {
    const [kind,id] = fieldValue(values,"source").split("/")
    const draft:Widget = {kind:fieldValue(values,"widget") as Widget["kind"],source:{kind:kind as "view"|"metric",id:id!},columns:[]}
    const kept = old && old.kind === draft.kind && old.source.kind === kind && old.source.id === id
    const resolved = kept ? {...draft,columns:list(values.columns ?? ""),...(values.label ? {label:values.label} : {}),...(values.value ? {value:values.value} : {})}
      : widgetDefaults(d,draft)
    checkWidget(d,resolved)
    const widgets = [...spec.widgets]
    widgets.splice(pos,old ? 1 : 0,resolved)
    return save(widgets)
  })
  if (old) {
    for (const [command,offset] of [["up",-1],["down",1]] as const) if (spec.widgets[pos+offset]) f.action(command,offset < 0 ? "Move up" : "Move down",() => {
      const widgets = [...spec.widgets]
      widgets.splice(pos,1)
      widgets.splice(pos+offset,0,old)
      save(widgets)
      return {item:base+"/widget/"+(pos+offset)}
    },"quiet")
    f.action("remove","Remove widget",() => save(spec.widgets.filter(w => w !== old)),"danger")
  }
}

function reportEditor(f:Form,ctx:Context,d:DraftDomain,id:string,parts:string[]) {
  const current = find(d,"report",id)
  const spec = current ? reportSpec(current) : undefined
  const base = itemFor(d,"report",id)
  if (current) f.panel.starters = [...spec!.widgets.map((w,i) => entry(base+"/widget/"+i,widgetTitle(w),w.columns.join(", ") || w.value || "", "Widget")),entry(base+"/widget/+","Add widget")]
  if (current && parts[0] === "widget") return widgetEditor(f,d,current,spec!,parts[1] ?? "+")
  f.heading(spec?.title ?? "New report page",spec ? spec.widgets.length+" widgets · each number names the records behind it." : "A report page is an ordered set of tiles, charts and tables bound to views and metrics.")
  if (!current) f.field("id","Stable key")
  f.field("title","Title",spec?.title ?? "")
  const key = ctx.editor.id+"/"+base
  const bound = spec?.widgets.map((w,i) => {
    const {view,spec:viewed} = widgetColumns(d,w)
    return {shape:{kind:w.kind,title:(i+1)+". "+widgetTitle(w),columns:w.columns,...(w.label ? {label:w.label} : {}),...(w.value ? {value:w.value} : {}),...(w.source.kind === "metric" ? unitOf(metricSpec(find(d,"metric",w.source.id)!)) : {})},view,spec:viewed}
  }) ?? []
  if (current) sampleField(f,d,results(f,ctx,key,bound))
  f.action("save",current ? "Save page" : "Add report page",values => {
    const next:ReportSpec = {title:fieldValue(values,"title"),widgets:spec?.widgets ?? []}
    if (!next.title) throw Error("Give this page a title.")
    const saved = saveSpec(d,"report",current,current?.id ?? fieldValue(values,"id"),undefined,next,x => checkReport(d,reportSpec(x)))
    return {item:itemFor(d,"report",saved.id)}
  })
  if (!current) return
  if (bound.length) previewAction(f,ctx,d,key,[...new Set(bound.map(b => b.view))])
  undoControls(f,d,"report",current,ctx.published)
  f.action("remove","Delete page",() => {
    d.declarations.splice(d.declarations.indexOf(current),1)
    return {item:d.namespace,message:"Report page removed from the draft."}
  },"danger")
}

export function viewBuilder(f:Form,ctx:Context,d:DraftDomain,kind:string,id:string,parts:string[]) {
  f.panel.starters = [...viewAdds(d.namespace),...viewItems(d)]
  if (kind === "view") viewEditor(f,ctx,d,id,parts)
  else if (kind === "metric") metricEditor(f,ctx,d,id)
  else reportEditor(f,ctx,d,id,parts)
}
