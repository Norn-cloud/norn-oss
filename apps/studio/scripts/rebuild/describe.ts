import assert from "node:assert/strict"
import { canonical } from "./compare.ts"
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
    objectType?:{
      properties:{id:string;type:ValueType}[]
      invariants?:{id:string}[]
      lifecycles?:unknown[]
      identity?:{properties:string[];namingSeries?:unknown}[]
      links?:{id:string}[]
    }
    rules?:{actions?:string[]}[]
    markings?:{id:string}[]
  }
}
export type Scenario = {name:string;steps:{op:string;actionId?:string;idempotencyKey?:string;expect?:{assertReceipt?:boolean}}[];pack?:unknown;org?:string;env?:string}
export const extension=(a:Artifact)=>a.payload.extensions?.["norn.v2/1.0.0"]

export function describe(artifacts:Artifact[], scenarios:Scenario[]) {
  return inventory(artifacts,scenarios).brief
}

const identity=({kind,owner,key}:Construct)=>JSON.stringify([kind,owner,key])

export function inventory(artifacts:Artifact[], scenarios:Scenario[]=[]) {
  const brief:Construct[]=[]
  const definitions=new Map<string,unknown>()
  function record(construct:Construct,definition:object) {
    const id=identity(construct)
    assert(!definitions.has(id),"Ambiguous "+construct.kind+" definition")
    assert(definition!==undefined,"Missing "+construct.kind+" definition")
    definitions.set(id,definition)
    brief.push(construct)
  }
  const add=(kind:Kind,owner:string,key:string,value:object)=>record({kind,owner,key},value)
  const produces=new Set<string>()
  const connectors=new Map<string,object[]>()
  for (const a of artifacts) {
    const {object,action,access,views,refusals}=extension(a) ?? {}
    if (object) {
      const owner=object.name
      const nativeObject=a.payload.objectType
      record({kind:"object",owner,key:owner,anchors:object.implements ?? [],
        domain:{version:object.version,scope:object.scope.join(","),timezone:object.timezone ?? ""}},
        [owner,object.implements,object.version,object.scope,object.timezone])
      for (const law of extension(a)?.laws ?? []) add("law",owner,law.ruleId,law)
      for (const [key,field] of Object.entries(object.properties)) {
        const property=nativeObject?.properties.find(p=>p.id===key)
        const native=property?.type
        const type:ValueType=field.named ? {kind:"named",name:field.named,inner:field.type} : {...field.type}
        if (native?.currencySource) type.currencySource=native.currencySource
        if (native?.additivity) type.additivity=native.additivity
        record({kind:"field",owner,key,type,...(field.markings?.[0] ? {marking:field.markings[0]} : {})},[field,property])
      }
      for (const key of object.unique ?? []) add("key",owner,key.join(","),
        [key,nativeObject?.identity?.find(i=>!i.namingSeries && i.properties.join(",")===key.join(","))])
      if (object.namingSeries) record({kind:"numbering",owner,key:owner,series:{...object.namingSeries,pad:String(object.namingSeries.pad)}},
        [object.namingSeries,nativeObject?.identity?.find(i=>i.namingSeries)])
      for (const [key,link] of Object.entries(object.links ?? {})) {
        const {target,cardinality:{to,required}}=link
        record({kind:"link",owner,key,link:{target,cardinality:to==="one" ? required?"one":"optional" : required?"oneOrMore":"many"}},
          [link,nativeObject?.links?.find(l=>l.id===key)])
      }
      if (object.lifecycle) add("lifecycle",owner,owner,[object.lifecycle,nativeObject?.lifecycles])
      if (object.implements?.includes("source.Synced")) add("observation",owner,owner,object)
      for (const invariant of nativeObject?.invariants ?? []) add("invariant",owner,invariant.id,invariant)
    }
    if (action) {
      const {actionId,bindings}=action.contract
      if (bindings.some(b=>b.mode==="produce")) produces.add(actionId)
      const owner=bindings[0]?.objectType ?? actionId
      add("action",owner,actionId,canonical(a))
      for (const [i,b] of bindings.entries()) add("binding",owner,actionId+"/"+b.name,[i,b])
      for (const [i,c] of (action.commands ?? []).entries()) {
        const uses=connectors.get(c.connector) ?? []
        uses.push([actionId,i,c])
        connectors.set(c.connector,uses)
      }
      for (const [i,w] of (action.writes ?? []).entries()) {
        const path=actionId+"/"+w.binding+"/"+w.property
        add("write",owner,path,[i,w])
        if (w.rule.program.body.lets.some(({op})=>!["const","read","param"].includes(op.kind))) add("expression",owner,path,w.rule)
      }
      for (const [i,w] of (action.linkWrites ?? []).entries()) add("write",owner,actionId+"/"+w.alias+"/"+w.link,[i,w])
      for (const [i,g] of (action.preconditions ?? []).entries()) add("guard",owner,actionId+"/"+i+"/"+g.refusal,g)
    }
    if (access) {
      add("policy",access.policyId,access.policyId,canonical(a))
      for (const [role,actions] of Object.entries(access.grants ?? {}))
        for (const id of actions) add("grant",access.policyId,role+"/"+id,
          {role,id,rules:a.payload.rules?.filter(r=>r.actions?.includes(id))})
      for (const r of refusals ?? []) add("refusal",access.policyId,r.code,r)
    }
    for (const m of a.payload.markings ?? []) add("marking",m.id,m.id,m)
    for (const v of views ?? []) {
      const view:ViewBrief={from:v.from,access:v.access ?? "",filtered:v.filter!==undefined,groupBy:v.groupBy ?? [],
        columns:v.select.map(({name,value})=>({name,measure:value.kind==="aggregate" ? value.fun ?? "" : value.kind==="field" ? "value" : value.kind,
          field:[...value.path?.hops ?? [],...value.path ? [value.path.property] : []].join(".")})),
        orderBy:(v.orderBy ?? []).map(o=>o.column+(o.direction==="desc" ? " desc" : "")).join(", "),
        limit:v.defaultLimit===undefined ? "" : String(v.defaultLimit),max:v.maxLimit===undefined ? "" : String(v.maxLimit)}
      record({kind:"view",owner:v.from,key:v.viewId,view},v)
      for (const [i,column] of v.select.entries()) if (column.value.kind==="aggregate")
        add("aggregate",v.from,v.viewId+"/"+column.name,[i,column])
    }
  }
  for (const [c,uses] of connectors) add("connector",c,c,uses)
  for (const s of scenarios) {
    assert(!Object.hasOwn(s,"pack"),"Replay cannot supply a replacement pack")
    add("scenario",s.name,s.name,s)
    const seeds=new Map<string,object[]>()
    for (const [i,step] of s.steps.entries()) {
      if (!["action","advance_clock","seed","get_object","reveal","list_objects","assert_invariant"].includes(step.op))
        throw Error("Scenario cannot replace rebuilt definitions")
      if (step.op==="seed" || (step.expect?.assertReceipt && step.actionId && produces.has(step.actionId))) {
        const id=step.idempotencyKey ?? String(i)
        const steps=seeds.get(id) ?? []
        steps.push([i,step])
        seeds.set(id,steps)
      }
    }
    for (const [seed,steps] of seeds) add("seed",s.name,seed,steps)
  }
  const order=Object.keys(controls)
  brief.sort((a,b)=>order.indexOf(a.kind)-order.indexOf(b.kind))
  return {brief,lookup:(construct:Construct)=>definitions.get(identity(construct))}
}
