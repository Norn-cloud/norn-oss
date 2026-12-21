import assert from "node:assert/strict"
import { controls, type Construct, type Kind, type ValueType, type ViewBrief } from "./controls.ts"

type ObjectType = {
  name:string
  version:string
  scope:string[]
  timezone?:string
  properties:Record<string,{type:ValueType;named?:string;markings?:string[]}>
  links?:Record<string,{target:string;cardinality:{to:string;required:boolean}}>
  unique?:string[][]
  lifecycle?:unknown
  namingSeries?:{prefix:string;pad:number;property:string;reset:string}
  implements?:string[]
}
type Extension = {
  laws?:{ruleId:string}[]
  object?:ObjectType
  views?:{viewId:string; from:string; access?:string; filter?:unknown; groupBy?:string[]; orderBy?:{column:string;direction?:string}[]; defaultLimit?:number; maxLimit?:number;
    select:{name:string;value:{kind:string;fun?:string;path?:{hops?:string[];property:string}}}[]}[]
  action?:{
    contract:{actionId:string;bindings:{mode:string;name:string;objectType:string}[]}
    commands?:{connector:string}[]
    writes?:{binding:string;property:string;rule:{program:{body:{lets:{op:{kind:string}}[]}}}}[]
    linkWrites?:{alias:string;link:string}[]
    preconditions?:{refusal:string}[]
  }
  access?:{policyId:string;grants?:Record<string,string[]>}
  refusals?:{code:string}[]
  synthesizedStub?:boolean
}
export type Artifact = {
  artifactId:string
  payload:{
    extensions?:Record<string,Extension>
    objectType?:{properties:{id:string;type:ValueType}[];invariants?:{id:string}[]}
    markings?:{id:string}[]
  }
}
export type Scenario = {name:string;steps:{op:string;actionId?:string;idempotencyKey?:string;expect?:{assertReceipt?:boolean}}[];pack?:unknown;org?:string;env?:string}
export const extension=(a:Artifact)=>a.payload.extensions?.["norn.v2/1.0.0"]

export function describe(artifacts:Artifact[], scenarios:Scenario[]) {
  const rows:Construct[]=[]
  const add=(kind:Kind,owner:string,key:string)=>rows.push({kind,owner,key})
  const produces=new Set<string>()
  const connectors=new Set<string>()
  for (const a of artifacts) {
    const {object,action,access,views,refusals}=extension(a) ?? {}
    if (object) {
      const owner=object.name
      rows.push({kind:"object",owner,key:owner,anchors:object.implements ?? [],
        domain:{version:object.version,scope:object.scope.join(","),timezone:object.timezone ?? ""}})
      for (const law of extension(a)?.laws ?? []) add("law",owner,law.ruleId)
      for (const [key,field] of Object.entries(object.properties)) {
        const native=a.payload.objectType?.properties.find(p=>p.id===key)?.type
        const type:ValueType=field.named ? {kind:"named",name:field.named,inner:field.type} : {...field.type}
        if (native?.currencySource) type.currencySource=native.currencySource
        if (native?.additivity) type.additivity=native.additivity
        rows.push({kind:"field",owner,key,type,...(field.markings?.[0] ? {marking:field.markings[0]} : {})})
      }
      for (const key of object.unique ?? []) add("key",owner,key.join(","))
      if (object.namingSeries) rows.push({kind:"numbering",owner,key:owner,series:{...object.namingSeries,pad:String(object.namingSeries.pad)}})
      for (const [key,{target,cardinality:{to,required}}] of Object.entries(object.links ?? {}))
        rows.push({kind:"link",owner,key,link:{target,cardinality:to==="one" ? required?"one":"optional" : required?"oneOrMore":"many"}})
      if (object.lifecycle) add("lifecycle",owner,owner)
      if (object.implements?.includes("source.Synced")) add("observation",owner,owner)
      for (const invariant of a.payload.objectType?.invariants ?? []) add("invariant",owner,invariant.id)
    }
    if (action) {
      const {actionId,bindings}=action.contract
      if (bindings.some(b=>b.mode==="produce")) produces.add(actionId)
      const owner=bindings[0]?.objectType ?? actionId
      add("action",owner,actionId)
      for (const b of bindings) add("binding",owner,actionId+"/"+b.name)
      for (const c of action.commands ?? []) connectors.add(c.connector)
      for (const w of action.writes ?? []) {
        const path=actionId+"/"+w.binding+"/"+w.property
        add("write",owner,path)
        if (w.rule.program.body.lets.some(({op})=>!["const","read","param"].includes(op.kind))) add("expression",owner,path)
      }
      for (const w of action.linkWrites ?? []) add("write",owner,actionId+"/"+w.alias+"/"+w.link)
      for (const [i,g] of (action.preconditions ?? []).entries()) add("guard",owner,actionId+"/"+i+"/"+g.refusal)
    }
    if (access) {
      add("policy",access.policyId,access.policyId)
      for (const [role,actions] of Object.entries(access.grants ?? {}))
        for (const id of actions) add("grant",access.policyId,role+"/"+id)
      for (const r of refusals ?? []) add("refusal",access.policyId,r.code)
    }
    for (const m of a.payload.markings ?? []) add("marking",m.id,m.id)
    for (const v of views ?? []) {
      const view:ViewBrief={from:v.from,access:v.access ?? "",filtered:v.filter!==undefined,groupBy:v.groupBy ?? [],
        columns:v.select.map(({name,value})=>({name,measure:value.kind==="aggregate" ? value.fun ?? "" : value.kind==="field" ? "value" : value.kind,
          field:[...value.path?.hops ?? [],...value.path ? [value.path.property] : []].join(".")})),
        orderBy:(v.orderBy ?? []).map(o=>o.column+(o.direction==="desc" ? " desc" : "")).join(", "),
        limit:v.defaultLimit===undefined ? "" : String(v.defaultLimit),max:v.maxLimit===undefined ? "" : String(v.maxLimit)}
      rows.push({kind:"view",owner:v.from,key:v.viewId,view})
      for (const column of v.select) if (column.value.kind==="aggregate") add("aggregate",v.from,v.viewId+"/"+column.name)
    }
  }
  for (const c of connectors) add("connector",c,c)
  for (const s of scenarios) {
    assert(!Object.hasOwn(s,"pack"),"Replay cannot supply a replacement pack")
    add("scenario",s.name,s.name)
    const seeds=new Set<string>()
    for (const [i,step] of s.steps.entries()) {
      if (!["action","advance_clock","seed","get_object","reveal","list_objects","assert_invariant"].includes(step.op))
        throw Error("Scenario cannot replace rebuilt definitions")
      if (step.op==="seed" || (step.expect?.assertReceipt && step.actionId && produces.has(step.actionId)))
        seeds.add(step.idempotencyKey ?? String(i))
    }
    for (const seed of seeds) add("seed",s.name,seed)
  }
  const order=Object.keys(controls)
  return rows.sort((a,b)=>order.indexOf(a.kind)-order.indexOf(b.kind))
}
