import type { DraftDomain, DraftObject, DraftInterface, Blueprint } from "../exact/studio-schema.ts"
import { domainPolicyName } from "./domain-source.ts"
import { memberId } from "../exact/security-model.ts"
import type { Compilation } from "./studio-compile.ts"
import { choice, entry, fieldValue, quantity, type Context, type Form } from "./studio-form.ts"
import { memberEditor } from "./studio-member-editor.ts"
import { typeEditor } from "./studio-type-editor.ts"
import { zoneOptions } from "./studio-zones.ts"
import { packSetup, studioPackChoices, studioPacks } from "./studio-packs.ts"
import { viewKinds } from "./studio-view-builder.ts"
import { viewAdds, viewBuilder, viewItems } from "./studio-view-editor.ts"

const list=(text:string)=>text.split(",").map(value=>value.trim()).filter(Boolean)
const go=(item:string)=>({item,readOnly:true,message:""})
const scopes=["org","tenant","environment","workspace","business_unit"] as const

const nsFor=(name:string,fallback:string)=>{
  const id=name.toLowerCase().replace(/[^a-z0-9]+/g,"_").replace(/^_|_$/g,"")
  return id ? /^[a-z]/.test(id) ? id : "domain_"+id : fallback
}
const scopeLabels = {org:"Organization",tenant:"Tenant",environment:"Environment",workspace:"Workspace",business_unit:"Business unit"}

function distinguish(choices:ReturnType<typeof choice>[]) {
  const counts=new Map<string,number>()
  for (const {label} of choices) counts.set(label,(counts.get(label) ?? 0)+1)
  return choices.map(item=>counts.get(item.label)===1 ? item : choice(item.id,item.label+" · "+item.id))
}

function domainForm(f:Form,ctx:Context,domain?:DraftDomain) {
  const {project}=ctx
  const domains=project.domains ?? []
  const packs=studioPackChoices(ctx.dir)
  for (const id of [domain?.pack?.id,...domain?.pack?.requires ?? []])
    if (id && !packs.some(item=>item.id===id)) packs.push(choice(id))
  const roles=project.duties.filter(duty=>memberId.test(duty.id)).map(duty=>choice(duty.id,duty.label))
  f.heading(domain?.name || domain?.namespace || "New domain","Group related objects and choose the domain’s members.")
  f.field("name","Name",domain?.name ?? domain?.namespace ?? "",[],"Choose a name your team will recognize.")
  const used=new Set([...domains.map(d=>d.namespace),...project.objects.map(o=>o.source)])
  let index=1
  while (used.has("domain_"+index)) index++
  const fallback="domain_"+index
  if (!domain) {
    f.panel.terms.push({id:fallback,kind:"namespaceDefault",flag:false})
    f.field("namespace","Permanent ID","",[],"Other domains use this namespace to refer to your objects. You can change it until you create the domain.")
  } else f.note(domain.namespace)
  f.field("version","Version",domain?.version ?? "1.0.0",[],"Identifies this version when you publish.")
  f.chips("scope","Keep records separate by",scopes.map(id=>choice(id,scopeLabels[id])),domain?.scope ?? ["org","environment"],
    "Each selected boundary separates records that would otherwise be shared.")
  f.select("timezone","Time zone",zoneOptions(domain?.timezone),domain?.timezone ?? "",
    "Sets the local time used for dates and schedules.")
  const policies=domain ? domain.declarations.flatMap(d=>{
    const id=domain.namespace+"."+d.id
    if (d.kind!=="policy" || !domainPolicyName(domain.namespace,id)) return []
    return [choice(id,typeof d.spec.label==="string" ? d.spec.label : id)]
  }) : []
  const pending=domain?.access && !policies.some(p=>p.id===domain.access)
  f.select("access","Access policy",[choice("","Not set"),...distinguish(policies),choice("__new__","Name a new policy")],pending ? "__new__" : domain?.access ?? "",
    "Actions use this policy. Choose one before publishing.")
  f.field("accessId","New policy name",pending ? domainPolicyName(domain.namespace,domain.access) : "",[],"Use a local name without dots, such as stock_access.")
  f.chips("readerRoles","Members",distinguish(roles),domain?.readerRoles ?? [],
    "These roles can read every record and run every action in this domain.")
  f.select("pack","Include in",[choice("","No pack"),...packs],domain?.pack?.id ?? "","Choose which installed pack this domain belongs to.")
  f.field("revision","Pack version",domain?.pack?.revision,[],"Pins this domain to a specific pack release.")
  f.chips("requires","Depends on",packs,domain?.pack?.requires ?? [],"These packs must be part of the model before publishing.")
  f.action("save",domain?"Save domain":"Create domain",values=>{
    const name=fieldValue(values,"name") || values.namespace || ""
    const namespace=domain?.namespace ?? (fieldValue(values,"namespace") || nsFor(name,fallback))
    if (!name) throw Error("Give this domain a name.")
    const scope=list(fieldValue(values,"scope")).map(id=>{
      const match=scopes.find(key=>key===id)
      if (!match) throw Error("Unknown scope "+id+".")
      return match
    })
    if (!scope.length || new Set(scope).size!==scope.length) throw Error("Choose one or more distinct scopes.")
    const selected=fieldValue(values,"access")
    const accessId=fieldValue(values,"accessId")
    const access=selected==="__new__" ? namespace+"."+accessId : selected
    if (access && !domainPolicyName(namespace,access))
      throw Error("Use a policy name without dots. Start with a lowercase letter and use only lowercase letters, digits or underscores.")
    const next:DraftDomain=domain ?? {namespace,version:"",scope,access,objects:[],interfaces:[],settings:[],declarations:[]}
    next.access=access
    next.name=name
    next.scope=scope
    next.version=fieldValue(values,"version")
    if (values.readerRoles) next.readerRoles=list(values.readerRoles)
    else delete next.readerRoles
    if (values.timezone) next.timezone=values.timezone
    else delete next.timezone
    const requires=list(values.requires ?? "")
    if (values.pack) studioPacks(ctx.dir)
    if (values.pack && requires.includes(values.pack)) throw Error("A pack cannot depend on itself.")
    if (values.pack) next.pack={id:values.pack,...(requires.length ? {requires} : {}),...(values.revision?{revision:values.revision}:{})}
    else if (values.requires || values.revision) throw Error("Choose the pack before adding a version or dependencies.")
    else delete next.pack
    if (!domain) (project.domains ??= []).push(next)
    return {item:namespace}
  })
  if (domain) f.action("delete","Delete domain",()=>{
    if (domain.objects.length || domain.interfaces.length || domain.settings.length || domain.declarations.length)
      throw Error("Remove each declaration before deleting its domain.")
    project.domains!.splice(project.domains!.indexOf(domain),1)
    return {item:"",message:"Domain removed from draft."}
  },"danger")
}

function ownerForm(f:Form,project:Blueprint,domain:DraftDomain,kind:string,owner?:DraftObject|DraftInterface) {
  const isObject=kind==="object"
  const object=owner && "unique" in owner ? owner : undefined
  f.heading(owner?.name ?? (isObject?"New object":"New interface"),isObject ? domain.namespace : "An interface name is published through the objects that implement it.")
  if (!owner || !isObject) f.field("name",isObject?"Object name":"Interface name",owner?.name,[],"Start with a capital letter, for example Parcel.")
  if (isObject) {
    f.field("title","Display name",object?.title)
    f.field("description","Description",object?.description)
    const types=(project.domains ?? []).flatMap(d=>d.objects.filter(o=>o!==object).map(o=>d.namespace+"."+o.name))
    const marks=(project.domains ?? []).flatMap(d=>[
      ...d.declarations.filter(item=>item.kind==="marking").map(item=>item.id),
      ...d.objects.flatMap(o=>[...o.markings ?? [],...o.fields.flatMap(field=>field.marking?[field.marking]:[])])])
    const ids=object?.fields.map(field=>choice(field.name)) ?? []
    f.select("extends","Build on",[choice("","No parent"),...[...new Set([...types,...object?.extends?[object.extends]:[]])].map(id=>choice(id))],
      object?.extends ?? "","Inherit the fields and relationships of another object.")
    f.chips("markings","Information labels",[...new Set(marks)].map(id=>choice(id)),object?.markings ?? [],
      "These labels apply to every record of this kind.",true)
    f.select("consumption","How records can be used",[choice("","Inherit"),choice("unrestricted","Any number of times"),choice("affine","At most once"),choice("linear","Exactly once")],object?.consumption ?? "","Controls whether an action can consume the same record again.")
    if (object && ids.length) {
      f.select("titleProperty","Record title",[choice("","Automatic"),...ids],object.titleProperty ?? "","Show this field as the record name.")
      f.chips("summaryColumns","Show in lists",ids,object.summaryColumns ?? [],"Selected fields appear in this order in record lists.")
    }
  }
  f.action("save",owner?"Save properties":isObject?"Create object":"Create interface",values=>{
    const name=object?.name ?? fieldValue(values,"name")
    if ([...domain.objects,...domain.interfaces].some(item=>item!==owner && item.name===name)) throw Error("This name is already in use.")
    if (!isObject && owner && owner.name!==name) {
      const current=domain.namespace+"."+owner.name
      for (const candidate of project.domains ?? []) for (const type of candidate.objects)
        type.implements=type.implements.map(anchor=>anchor===current ? domain.namespace+"."+name : anchor)
      owner.name=name
    }
    if (isObject) {
      const next:DraftObject=object ?? {name,fields:[],links:[],unique:[],ownedRows:[],implements:[]}
      for (const key of ["title","description","extends","titleProperty"] as const) {
        if (values[key]) next[key]=values[key]
        else if (values[key]!==undefined) delete next[key]
      }
      if (values.markings) next.markings=list(values.markings)
      else delete next.markings
      if (values.consumption) next.consumption=values.consumption as DraftObject["consumption"]
      else delete next.consumption
      if (values.summaryColumns) next.summaryColumns=list(values.summaryColumns)
      else if (values.summaryColumns!==undefined) delete next.summaryColumns
      if (!object) domain.objects.push(next)
    } else if (!owner) domain.interfaces.push({name,fields:[],links:[]})
    return {item:domain.namespace+"/"+kind+"/"+name}
  })
  if (owner) f.action("delete",isObject?"Delete object":"Delete interface",()=>{
    if ("unique" in owner) domain.objects.splice(domain.objects.indexOf(owner),1)
    else {
      const id=domain.namespace+"."+owner.name
      if (project.domains?.some(d=>d.objects.some(o=>o.implements.includes(id)))) throw Error("Remove the implementations of "+id+" before deleting the interface.")
      domain.interfaces.splice(domain.interfaces.indexOf(owner),1)
    }
    return {item:domain.namespace,message:owner.name+" removed from the draft. Review affected definitions before publishing."}
  },"danger")
}

function members(domain:DraftDomain,owner?:DraftObject|DraftInterface) {
  const ns=domain.namespace
  if (!owner) return [
    entry(ns+"/object/+","Add object"),entry(ns+"/interface/+","Add interface"),entry(ns+"/setting/+","Add setting"),...viewAdds(ns),
    ...domain.objects.map(item=>entry(ns+"/object/"+item.name,item.title || item.name,quantity(item.fields.length,"field"),"Object")),
    ...viewItems(domain),
    ...domain.interfaces.map(item=>entry(ns+"/interface/"+item.name,item.name,"","Interface")),
    ...domain.settings.map((item,i)=>entry(ns+"/setting/"+i,item.key,item.effectiveFrom,"Setting")),
    ...domain.declarations.flatMap((item,i)=>viewKinds.includes(item.kind)?[]:[entry(ns+"/declaration/"+i,item.id,item.owner,item.kind)]),
  ]
  const base=ns+("/"+("unique" in owner?"object":"interface")+"/"+owner.name)
  const rows=[entry(base,owner.name,ns,"Properties")]
  if ("unique" in owner) {
    rows.push(entry(base+"/field/+","Add field"),
      ...owner.fields.map((field,i)=>entry(base+"/field/"+i,field.name,field.type.kind,"Field")),
      entry(base+"/key/+","Add unique key"),
      ...owner.unique.map((key,i)=>entry(base+"/key/"+i,key.join(" + "),"","Unique")),
      entry(base+"/series/0",owner.namingSeries?.property ?? "Add numbering series",owner.namingSeries?.prefix,owner.namingSeries?"Series":""),
      entry(base+"/link/+","Add relationship"),
      ...owner.links.map((link,i)=>entry(base+"/link/"+i,link.name,link.target,link.cardinality)),
      entry(base+"/owned/+","Add owned collection"),
      ...owner.ownedRows.map((row,i)=>entry(base+"/owned/"+i,row.name,row.of,"Owned")),
      entry(base+"/implements/+","Implement interface"),
      ...owner.implements.map((item,i)=>entry(base+"/implements/"+i,item,"","Implements")))
  }
  return rows
}

export function ontologyEditor(f:Form,ctx:Context,compile:()=>Compilation) {
  const {project}=ctx
  const domains=project.domains ?? []
  const selected=f.panel.item || domains[0]?.namespace || "+"
  const [ns,kind,name,...parts]=selected.split("/")
  const domain=domains.find(d=>d.namespace===ns)
  const owner=kind==="object"?domain?.objects.find(o=>o.name===name):kind==="interface"?domain?.interfaces.find(o=>o.name===name):undefined
  const outline=[entry("+","New domain"),entry("+packs","Install a pack"),
    ...domains.flatMap(d=>[entry(d.namespace,d.name || d.namespace,d.pack?.id || quantity(d.objects.length,"object"),"Domain"),
      ...d.objects.map(o=>entry(d.namespace+"/object/"+o.name,o.name,d.namespace,"Object")),
      ...viewItems(d).map(item=>({...item,detail:d.namespace})),
      ...d.interfaces.map(o=>entry(d.namespace+"/interface/"+o.name,o.name,d.namespace,"Interface"))]),
    ...project.objects.map(o=>entry("+app/"+o.source,o.name,o.source,"App object"))]
  f.list("Model","Select a domain, object or interface to inspect its declarations.","Outline",outline)
  f.panel.item=selected
  if (ns==="+packs") {
    const packs=studioPacks(ctx.dir).filter(pack=>!project.objects.some(o=>o.source===pack.object.source))
    f.panel.starters=packs.map(pack=>entry("+packs/"+pack.id,pack.first.title,pack.summary,"Pack"))
    const pack=packs.find(item=>item.id===kind)
    if (pack) packSetup(f,ctx,pack)
    else f.heading("Install a pack",packs.length ? "Select an installed source pack to add its definitions and screens to this draft." : "All available packs are in this draft.")
    return
  }
  if (ns==="+app") {
    const object=project.objects.find(item=>item.source===kind)
    if (!object) throw Error("Choose an existing app object.")
    f.heading(object.name,object.source)
    if (object.kind==="records") f.action("fields","Edit record fields",()=>({...go(""),app:"object/"+object.source,section:"model"}),"quiet")
    f.action("edit","Open app object",()=>({...go("object/"+object.source),section:"apps"}))
    return
  }
  if (!domain) {
    if (selected!=="+") throw Error("This domain is no longer available. Reload the model.")
    f.panel.item="+"
    domainForm(f,ctx)
    return
  }
  f.panel.starters=members(domain,owner)
  const base=ns+"/"+kind+"/"+name
  if (kind==="setting" && name) typeEditor(f,domain,undefined,domain.namespace,[kind,name,...parts],project)
  else if (viewKinds.includes(kind!) && name) viewBuilder(f,ctx,domain,kind!,name,parts)
  else if (kind==="declaration") {
    const declaration=domain.declarations[Number(name)]
    if (declaration) f.heading(declaration.id,declaration.kind+" · View only")
  } else if (owner && parts.length) {
    if (!("unique" in owner)) throw Error("Choose an object to edit its members.")
    const [member,index,sub]=parts
    if (!member || !index || !f.panel.starters.some(row=>row.id===base+"/"+member+"/"+index) ||
        (sub!==undefined && (member!=="field" || index==="+" || sub!=="type"))) throw Error("This declaration changed. Reload the model.")
    if (parts[0]==="field") typeEditor(f,domain,owner,base,parts,project)
    else memberEditor(f,project,owner,base,parts)
  } else if ((kind==="object" || kind==="interface") && (owner || name==="+")) {
    ownerForm(f,project,domain,kind,owner)
    if (owner && kind==="interface") {
      const id=domain.namespace+"."+owner.name
      f.panel.starters=domains.flatMap(d=>d.objects.filter(o=>o.implements.includes(id)).map(o=>entry(d.namespace+"/object/"+o.name,o.name,d.namespace,"Implements")))
    }
  } else if (!kind) domainForm(f,ctx,domain)
  else throw Error("This declaration changed. Reload the model.")
  f.action("check","Check model",()=>{
    const result=compile()
    return {readOnly:true,message:"Model admitted.",lines:["Definition receipt · "+result.receipt]}
  },"quiet")
}
