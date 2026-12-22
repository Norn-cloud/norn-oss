import { authorAccess, type PolicyControls } from "./security-controls.ts"
import type { ControlEdit } from "./action-controls.ts"
import assert from "node:assert/strict"
import type { Outcome, StudioPanel } from "../../exact/studio-view.ts"

export type Controls = {
  view(app:string, section:string, item:string): Promise<StudioPanel>
  submit(panel:StudioPanel, command:string, changes:Record<string,string>): Promise<Outcome>
}

export const controls = {
  object:"domain",lifecycle:"domain",field:"type",key:"member",numbering:"member",link:"member",
  refusal:"domain",action:"domain",binding:"domain",write:"domain",guard:"domain",expression:"domain",
  invariant:"domain",law:"domain",view:"view",aggregate:"view",
  policy:"domain",grant:"domain",marking:"domain",observation:"domain",connector:"domain",seed:"domain",scenario:"domain",
} as const

export type Kind = keyof typeof controls
export type ValueType = {
  kind:string; maxBytes?:number; lo?:string|number; hi?:string|number; scale?:number; rounding?:string
  values?:string[]; inner?:ValueType; name?:string; maxLen?:number
  currencySource?:{property:string;links?:string[]}; additivity?:{kind:string}
}
export type ViewBrief = {
  from:string; access:string; filtered:boolean; groupBy:string[]; columns:{name:string;measure:string;field:string}[]
  orderBy:string; limit:string; max:string
}
export type Construct = {
  security?:PolicyControls; edits?:ControlEdit[]; via?:{kind:Kind;key:string}
  kind:Kind; owner:string; key:string; type?:ValueType; marking?:string
  domain?:{version:string;scope:string;timezone:string;accessId?:string}; anchors?:string[]
  link?:{target:string;cardinality:string}; series?:{prefix:string;reset:string;pad:string;property:string}
  view?:ViewBrief
}
export type Attempt = {construct:Construct; saved:boolean; gap:string; file:string}
const file = (kind:Kind) => "apps/studio/scripts/studio-"+controls[kind]+"-editor.ts"

export function available(panel:StudioPanel, command:string, values:Record<string,string>) {
  return panel.controls.some(c=>c.id===command) && Object.entries(values).every(([key,value])=>{
    const f=panel.fields.find(field=>field.key===key)
    const multi=panel.terms?.find(t=>t.id===key && !t.flag && ["multiple","creatable"].includes(t.kind))
    if (f && multi) return multi.kind==="creatable" || value.split(",").every(id=>f.options.some(o=>o.id===id.trim()))
    return f && (!f.options.length || (f.multiline && panel.terms?.some(t=>t.flag && t.id===key)) || f.options.some(o=>o.id===value))
  })
}

export async function publish(ui:Controls, app:string) {
  for (const command of ["review","publish"]) {
    const panel=await ui.view(app,"releases","@")
    assert.equal(panel.section,"releases")
    if (command==="publish") assert.match(panel.review,/^[a-f0-9]{64}$/)
    const changes=command==="publish" && panel.fields.some(field=>field.key==="widening") ? {widening:"confirm"} : {}
    assert(available(panel,command,changes))
    const result=await ui.submit(panel,command,changes)
    assert(result.ok,result.message)
  }
}

class Missing extends Error {}

export async function edit(ui:Controls,item:string,command:string,values:Record<string,string>={}) {
  const panel=await ui.view("","model",item)
  if (panel.section!=="model" || panel.item!==item || !available(panel,command,values))
    throw new Missing("missing "+command+" control")
  const changes=Object.fromEntries(Object.entries(values).filter(([key,value])=>panel.fields.find(f=>f.key===key)?.value!==value))
  const answer=await ui.submit(panel,command,changes)
  if (!answer.ok) throw Error(answer.message)
  return answer.item
}

export async function authorView(ui:Controls,ns:string,id:string,view:ViewBrief) {
  if (view.filtered) return "view filter"
  const local=id.slice(ns.length+1)
  const item=await edit(ui,ns+"/view/+","save",{id:local,from:route(view.from).name})
  if (view.groupBy.length) await edit(ui,item,"save",{groupBy:view.groupBy.join(",")})
  for (const column of view.columns) {
    if (!["value","count","sum","avg","min","max"].includes(column.measure)) return "computed view column"
    await edit(ui,item+"/column/+","save",{name:column.name,measure:column.measure,field:column.field})
  }
  const [orderBy="",thenBy]=view.orderBy.split(", ")
  await edit(ui,item,"save",{orderBy,limit:view.limit,max:view.max})
  if (thenBy) await edit(ui,item,"save",{thenBy})
  return ""
}

export async function valueType(ui:Controls,item:string,type:ValueType):Promise<string> {
  const current=await ui.view("","model",item)
  if (current.fields.find(f=>f.key==="kind")?.value!==type.kind) await edit(ui,item,"save",{kind:type.kind})
  const values:Record<string,string>={}
  for (const key of ["maxBytes","lo","hi","scale","rounding","maxLen"] as const)
    if (type[key]!==undefined) values[key]=String(type[key])
  if (type.name) values.typeName=type.name
  if (type.values) values.values=type.values.join("\n")
  if (type.additivity) values.additivity=type.additivity.kind
  if (type.currencySource) {
    values.currencyProperty=type.currencySource.property
    values.currencyLinks=type.currencySource.links?.join(",") ?? ""
  }
  if (Object.keys(values).length) await edit(ui,item,"save",values)
  if (type.inner) return valueType(ui,await edit(ui,item,"nested"),type.inner)
  const rounding=current.fields.find(f=>f.key==="rounding")
  if (type.kind==="decimal" && type.rounding===undefined && rounding && !rounding.options.some(o=>o.id===""))
    return "omit decimal rounding"
  return ""
}

export function route(owner:string) {
  const dot=owner.lastIndexOf(".")
  return {ns:owner.slice(0,dot),name:owner.slice(dot+1),base:owner.slice(0,dot)+"/object/"+owner.slice(dot+1)}
}

export async function drive(ui:Controls, brief:readonly Construct[], keepGoing:boolean) {
  const opening=await ui.view("","apps","+domains")
  assert.equal(opening.apps.length,0)
  assert.equal(opening.release,"Unpublished")
  const domains=new Set<string>()
  const roles=new Set<string>()
  const marked=new Set<string>()
  const attempts:Attempt[]=[]
  const forms=new Map<string,StudioPanel>()
  const views=new Set<string>()
  const basis=(c:Construct)=>c.kind==="field" && !c.via && !c.type?.currencySource
  const ordered=[...brief.filter(c=>c.kind==="object"),...brief.filter(basis),
    ...brief.filter(c=>c.kind==="link"),...brief.filter(c=>c.kind!=="object" && c.kind!=="link" && c.kind!=="seed" && !basis(c)),...brief.filter(c=>c.kind==="seed")]
  for (const construct of ordered) {
    const {owner,kind,key,type,marking}=construct
    const {ns,name,base}=route(owner)
    const result:Attempt={construct,saved:false,gap:"",file:file(kind)}
    attempts.push(result)
    try {
      if (construct.security) {
        result.file="apps/studio/scripts/studio-security.ts"
        await authorAccess(ui,construct.security,roles)
      } else if (construct.via) {
        const {kind,key}=construct.via
        const source=attempts.find(a=>a.construct.kind===kind && a.construct.key===key)
        if (!source?.saved) throw new Missing("missing "+kind+" control")
        result.file=source.file
      } else if (construct.edits?.length) {
        result.file="apps/studio/scripts/studio-"+(kind==="scenario"?"draft-scenario":["law","invariant","lifecycle"].includes(kind)?"laws":"actions")+".ts"
        for (const {item,values} of construct.edits) {
          const panel=await ui.view("","declarations",item)
          if (panel.section!=="declarations" || panel.item!==item || !available(panel,"save",values))
            throw new Missing("missing "+kind+" declaration control")
          const answer=await ui.submit(panel,"save",values)
          if (!answer.ok) throw Error(item+" · "+answer.message)
        }
      } else if (kind==="object") {
        if (!domains.has(ns)) {
          await edit(ui,"+","save",{name:ns,namespace:ns,...(construct.domain?.accessId ? {access:"__new__"} : {}),...construct.domain})
          domains.add(ns)
        }
        await edit(ui,ns+"/object/+","save",{name})
        for (const anchor of construct.anchors ?? []) await edit(ui,base+"/implements/+","create",{interface:anchor})
      } else if (kind==="field" && type) {
        const field=await edit(ui,base+"/field/+","add",{name:key,kind:type.kind})
        if (marking) {
          const labels=(await ui.view("","model",field)).fields.find(f=>f.key==="marking")
          await edit(ui,field,"save",labels?.options.some(o=>o.id===marking) ? {marking} : {marking:"__new__",newMarking:marking})
          marked.add(marking)
        }
        result.gap=await valueType(ui,await edit(ui,field,"type"),type)
      } else if (kind==="key") {
        const [first,...rest]=key.split(",")
        const item=await edit(ui,base+"/key/+","create",{field:first!})
        for (const [i,member] of rest.entries()) {
          await edit(ui,item,"member")
          await edit(ui,item,"save",{["member/"+(i+1)]:member})
        }
      } else if (kind==="link" && construct.link) {
        await edit(ui,base+"/link/+","create",{name:key,...construct.link})
      } else if (kind==="numbering" && construct.series) {
        const path=base+"/series/0"
        const field=(await ui.view("","model",path)).fields.find(f=>f.key==="property")
        const series=construct.series
        const options=series.property && !field?.options.some(o=>o.id===series.property)
          ? {...series,property:"__new__",newProperty:series.property} : series
        await edit(ui,path,"create",options)
      } else if (kind==="marking" && marked.has(key)) {
        result.file=file("field")
      } else if (kind==="view" && construct.view) {
        result.gap=await authorView(ui,ns,key,construct.view)
        if (!result.gap) views.add(key)
      } else if (kind==="aggregate" && views.has(key.slice(0,key.lastIndexOf("/")))) {
      } else {
        const item=domains.has(ns) ? ns : domains.values().next().value ?? "+"
        const panel=forms.get(item) ?? await ui.view("","model",item)
        forms.set(item,panel)
        const found=panel.starters?.some(s=>s.id.endsWith("/"+kind+"/+"))
        throw new Missing((found ? "unmapped control " : "add ")+kind)
      }
      result.saved=true
      if (!keepGoing && result.gap) break
    } catch (error) {
      if (!(error instanceof Missing)) throw error
      result.gap=error.message
      if (!keepGoing) break
    }
  }
  return attempts
}
