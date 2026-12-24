import { createParser } from "@openuidev/lang-core"
import { screen, UI } from "../exact/screens.ts"
import { identifier, pinTile, readPinWidget, type Reader, type Selection, type Tile } from "../exact/studio-pinned-artifact.ts"
import { validateViewPage } from "../exact/work-pages.ts"
import { viewWidget } from "../exact/view-widgets.ts"
import { installedView } from "./view-access.ts"
import { validateWidget } from "./view-admission.ts"
import type { InstalledCatalog } from "./studio-compile.ts"

type Mode = "Thread"|"Live"|"Compare"
type Plan = { mode:Mode; left:string; right:string }
type Reading = { unit:string; scope:string; tile:Tile }
type Room = { actor:string; space:string; room:string; orgId:string; environmentId:string }
type Binding = { id:string; page:string; index:number; view:string; unit?:string; scope?:string; action?:string }
export type PaneContext = Room & {
  roles:readonly string[]
  catalog?:InstalledCatalog
  pages:readonly unknown[]
  bindings:readonly Binding[]
  actions:readonly string[]
  thread:string
  reader:Reader
  current:()=>boolean
}

const text = {type:"string"}
const schema = {$defs:{Panes:{type:"object",additionalProperties:false,properties:{mode:text,left:text,right:text}}}}
const source = ({mode,left,right}:Plan)=>`root=Panes("${mode}","${left}","${right}")`

export function pinnedPanes(selection:Selection) {
  const [left,right] = selection.comparison ?? [selection.table ?? selection.gallery ?? "",""]
  return source({mode:right ? "Compare" : left ? "Live" : "Thread",left,right})
}

export function parsePanes(code:string):Plan {
  if (typeof code!=="string" || code.length>512) throw Error("Invalid pane plan")
  const {root,meta} = createParser(schema,"Panes").parse(code)
  if (!root || root.typeName!=="Panes" || root.statementId!=="root" || root.partial || root.hasDynamicProps ||
      meta.incomplete || meta.errors.length || meta.statementCount!==1 || meta.unresolved.length || meta.orphaned.length)
    throw Error("Expected one static pane plan")
  const {mode,left,right} = root.props
  if (mode!=="Thread" && mode!=="Live" && mode!=="Compare" ||
      typeof left!=="string" || typeof right!=="string" ||
      (mode==="Thread" ? left!=="" : !identifier(left)) ||
      (mode==="Compare" ? !identifier(right) || right===left : right!=="")) throw Error("Invalid pane targets")
  const plan:Plan = {mode,left,right}
  if (code.replace(/\s/g,"")!==source(plan)) throw Error("Only literal panes are allowed")
  return plan
}

export function difference(a:Reading,b:Reading) {
  if (!a.unit || a.unit!==b.unit || !a.scope || a.scope!==b.scope || a.tile.status!=="available" ||
      b.tile.status!=="available" || a.tile.snapshot!==b.tile.snapshot) return null
  const values = [a.tile.value,b.tile.value]
  if (!values.every(v=>v.length<=80 && /^-?(0|[1-9]\d*)(\.\d+)?$/.test(v))) return null
  const scale = Math.max(...values.map(v=>v.split(".")[1]?.length ?? 0))
  function integer(v:string) {
    const [whole,fraction=""] = v.split(".")
    return BigInt(whole+fraction.padEnd(scale,"0"))
  }
  const delta = integer(b.tile.value)-integer(a.tile.value)
  const digits = (delta<0n ? -delta : delta).toString().padStart(scale+1,"0")
  return (delta<0n ? "-" : "")+(scale ? digits.slice(0,-scale)+"."+digits.slice(-scale) : digits)
}

function resolve(context:PaneContext,plan:Plan) {
  const {reader,orgId,environmentId,roles,catalog} = context
  if (!context.current() || !context.actor || !identifier(context.room) || !identifier(context.space) ||
      reader.orgId!==orgId || reader.environmentId!==environmentId) throw Error("Room unavailable")
  return [plan.left,plan.right].filter(Boolean).map(id=>{
    const matches = context.bindings.filter(item=>item.id===id)
    const binding = matches[0]
    if (!binding || matches.length!==1) throw Error("Unknown widget")
    const pages = context.pages.map(page=>validateViewPage(page)).filter(page=>page.id===binding.page)
    const page = pages[0]
    if (!page || !catalog || pages.length!==1 || page.definition!==catalog.receiptSha256) throw Error("Stale view")
    const widget = viewWidget(page.widgets[binding.index])
    if (widget.view!==binding.view) throw Error("Widget binding changed")
    const artifacts = catalog.artifacts.filter(a=>a.scope?.orgId===orgId && a.scope.environmentId===environmentId)
    const view = installedView(artifacts,page.source,widget.view)
    if (!view.permits(roles)) throw Error("View unavailable")
    validateWidget(widget,view.columns)
    return {binding,widget,title:page.title}
  })
}

const scopeOf = (c:Room)=>JSON.stringify([c.orgId,c.environmentId,c.actor,c.space,c.room])

export async function composePanes(context:PaneContext,code:string,narrow:boolean,selected:"A"|"B"="A") {
  const plan = parsePanes(code)
  const targets = resolve(context,plan)
  const readings = await Promise.all(targets.map(async ({binding,widget,title})=>{
    const read = await readPinWidget(context.reader,widget)
    if (read.status==="denied") throw Error("View unavailable")
    const metrics = widget.kind==="metrics" ? widget.columns.map(column=>{
      const tile = pinTile(read,column)
      return {id:column,label:column,value:tile.status==="available" ? tile.value :
        tile.status==="stale" ? "Stale" : "Unavailable",tone:"neutral",tile}
    }) : []
    const rows = read.status==="available" && widget.kind!=="metrics" ? read.rows.map(row=>Object.fromEntries(row)) : []
    const reading = metrics.length===1 ? {unit:binding.unit ?? "",scope:JSON.stringify([scopeOf(context),binding.scope ?? ""]),tile:metrics[0]!.tile} : null
    return {id:binding.id,title,widget,metrics,reading,rows,status:read.status}
  }))
  if (!context.current()) throw Error("Room unavailable")
  const [a,b] = readings
  const delta = a?.reading && b?.reading ? difference(a.reading,b.reading) : null
  const active = narrow && b ? [selected==="B" ? b : a!] : readings
  const labels = active.map(pane=>UI.note(pane.title))
  const layout = screen("room","Room","indigo",labels.length===2 ? UI.columns(labels[0]!,labels[1]!) :
    labels[0] ?? UI.note(context.thread))
  function display(pane:typeof a) {
    if (!pane) return []
    if (pane.metrics.length) return pane.metrics.map(({id,label,value,tone})=>({id,label,value,tone}))
    if (pane.status!=="available") return [{id:"status",label:pane.title,value:pane.status==="stale" ? "Stale" : "Unavailable",tone:"neutral"}]
    return pane.rows.slice(0,24).flatMap((row,i)=>Object.entries(row).map(([label,value])=>
      ({id:i+"-"+label,label,value,tone:"neutral"})))
  }
  const props = {narrow,selected,thread:plan.mode==="Thread" ? context.thread : "",leftTitle:a?.title ?? "",rightTitle:b?.title ?? "",
    left:display(a),right:display(b),delta:delta===null ? "" : delta+" "+a!.reading!.unit}
  return {mode:plan.mode,layout,panes:active,props,delta}
}

export function spaceShortcuts() {
  const visits = new Map<string,{scope:string; code:string; count:number}>()
  function visible(context:PaneContext,code:string) {
    const plan = parsePanes(code)
    const targets = resolve(context,plan)
    if (!targets.length || targets.some(t=>t.binding.action && !context.actions.includes(t.binding.action))) return null
    return {scope:scopeOf(context),code:source(plan),title:targets.map(t=>t.title).join(" / "),
      actions:targets.flatMap(t=>t.binding.action ? [t.binding.action] : [])}
  }
  function visit(context:PaneContext,code:string) {
    const item = visible(context,code)
    if (!item) return
    const key = JSON.stringify([item.scope,item.code])
    const count = (visits.get(key)?.count ?? 0)+1
    visits.delete(key)
    visits.set(key,{scope:item.scope,code:item.code,count})
    if (visits.size>256) visits.delete(visits.keys().next().value!)
  }
  function list(context:PaneContext) {
    return [...visits.values()].reverse().flatMap(v=>{
      if (v.scope!==scopeOf(context) || v.count<2) return []
      try {
        const item = visible(context,v.code)
        return item ? [item] : []
      } catch { return [] }
    }).slice(0,24)
  }
  function open(context:PaneContext,code:string) {
    const item = list(context).find(v=>v.code===code)
    if (!item) throw Error("Shortcut unavailable")
    return {kind:"preview" as const,code:item.code,actions:item.actions}
  }
  return {visit,list,open}
}
