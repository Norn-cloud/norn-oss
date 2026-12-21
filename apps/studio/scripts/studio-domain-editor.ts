import type { DraftDomain, DraftObject, DraftInterface, Blueprint } from "../exact/studio-schema.ts"
import type { Compilation } from "./studio-compile.ts"
import { choice, entry, fieldValue, quantity, type Context, type Form } from "./studio-form.ts"
import { memberEditor } from "./studio-member-editor.ts"
import { typeEditor } from "./studio-type-editor.ts"
import { packSetup, studioPacks } from "./studio-packs.ts"
import { typeSource } from "./model-source.ts"
import { viewKinds } from "./studio-view-builder.ts"
import { viewBuilder, viewStarters } from "./studio-view-editor.ts"

const list=(text:string)=>text.split(",").map(value=>value.trim()).filter(Boolean)
const go=(item:string)=>({item,readOnly:true,message:""})
const scopes=["org","tenant","environment","workspace","business_unit"] as const

function domainForm(f:Form,project:Blueprint,domain?:DraftDomain) {
  f.heading(domain?.namespace ?? "New domain",domain ? "Domain properties" : "Choose a permanent namespace for this group of definitions.")
  if (!domain) f.field("namespace","Namespace","",[],"For example, inventory")
  f.field("version","Version",domain?.version ?? "1.0.0")
  f.field("scope","Scope",domain?.scope.join(", ") ?? "org, environment",[],scopes.join(", "))
  f.field("timezone","Time zone",domain?.timezone ?? "",[],"Optional IANA time zone")
  f.field("access","Access policy",domain?.access ?? "",[],"Qualified policy that reads this domain. Defaults to the namespace followed by .reader.")
  f.field("readerRoles","Reader roles",domain?.readerRoles?.join(", ") ?? "",[],"Comma-separated duties. Defaults to the namespace followed by _reader.")
  f.field("pack","Pack",domain?.pack?.id)
  f.field("revision","Pack revision",domain?.pack?.revision)
  f.field("requires","Required packs",domain?.pack?.requires?.join(", "),[],"Separate pack names with commas.")
  f.action("save",domain?"Save domain":"Create domain",values=>{
    const namespace=domain?.namespace ?? fieldValue(values,"namespace")
    const scope=list(fieldValue(values,"scope")).map(id=>{
      const match=scopes.find(key=>key===id)
      if (!match) throw Error("Unknown scope "+id+".")
      return match
    })
    if (!scope.length || new Set(scope).size!==scope.length) throw Error("Choose one or more distinct scopes.")
    const next:DraftDomain=domain ?? {namespace,version:"",scope,access:namespace+".reader",objects:[],interfaces:[],settings:[],declarations:[]}
    next.scope=scope
    next.version=fieldValue(values,"version")
    next.readerRoles=list(values.readerRoles || namespace.replaceAll(".","_")+"_reader")
    const access=values.access || namespace+".reader"
    if (!access.startsWith(namespace+".") || !/^[a-z][a-z0-9_]*$/.test(access.slice(namespace.length+1)))
      throw Error("Name the access policy inside this domain, such as "+namespace+".reader.")
    next.access=access
    if (values.timezone) next.timezone=values.timezone
    else delete next.timezone
    if (values.pack) next.pack={id:values.pack,requires:list(values.requires ?? ""),...(values.revision?{revision:values.revision}:{})}
    else if (values.requires || values.revision) throw Error("Name the pack before adding a revision or dependencies.")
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
    f.field("extends","Parent type",object?.extends,[],"Optional qualified name")
    f.field("markings","Object markings",object?.markings?.join(", "),[],"Separate marking names with commas.")
    f.select("consumption","Consumption",[choice("","Inherit"),choice("unrestricted","Unrestricted"),choice("affine","Affine"),choice("linear","Linear")],object?.consumption ?? "")
    f.field("titleProperty","Title field",object?.titleProperty)
    f.field("summaryColumns","Summary fields",object?.summaryColumns?.join(", "))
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
        else delete next[key]
      }
      if (values.markings) next.markings=list(values.markings)
      else delete next.markings
      if (values.consumption) next.consumption=values.consumption as DraftObject["consumption"]
      else delete next.consumption
      if (values.summaryColumns) next.summaryColumns=list(values.summaryColumns)
      else delete next.summaryColumns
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
    entry(ns+"/object/+","Add object"),entry(ns+"/interface/+","Add interface"),entry(ns+"/setting/+","Add setting"),
    ...domain.objects.map(item=>entry(ns+"/object/"+item.name,item.title || item.name,quantity(item.fields.length,"field"),"Object")),
    ...domain.interfaces.map(item=>entry(ns+"/interface/"+item.name,item.name,"","Interface")),
    ...domain.settings.map((item,i)=>entry(ns+"/setting/"+i,item.key,item.effectiveFrom,"Setting")),
    ...domain.declarations.flatMap((item,i)=>viewKinds.includes(item.kind)?[]:[entry(ns+"/declaration/"+i,item.id,item.owner,item.kind)]),
    ...viewStarters(domain),
  ]
  const base=ns+("/"+("unique" in owner?"object":"interface")+"/"+owner.name)
  const rows=[entry(base,owner.name,ns,"Properties")]
  if ("unique" in owner) {
    rows.push(entry(base+"/field/+","Add field"),
      ...owner.fields.map((field,i)=>entry(base+"/field/"+i,field.name,typeSource(field.type),"Field")),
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
    ...domains.flatMap(d=>[entry(d.namespace,d.namespace,d.pack?.id || quantity(d.objects.length,"object"),"Domain"),
      ...d.objects.map(o=>entry(d.namespace+"/object/"+o.name,o.name,d.namespace,"Object")),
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
    domainForm(f,project)
    return
  }
  f.panel.starters=members(domain,owner)
  const base=ns+"/"+kind+"/"+name
  if (kind==="setting" && name) typeEditor(f,domain,undefined,domain.namespace,[kind,name,...parts])
  else if (viewKinds.includes(kind!) && name) viewBuilder(f,ctx,domain,kind!,name,parts)
  else if (kind==="declaration") {
    const declaration=domain.declarations[Number(name)]
    if (declaration) f.heading(declaration.id,declaration.kind+" · View only")
  } else if (owner && parts.length) {
    if (!("unique" in owner)) throw Error("Choose an object to edit its members.")
    const [member,index,sub]=parts
    if (!member || !index || !f.panel.starters.some(row=>row.id===base+"/"+member+"/"+index) ||
        (sub!==undefined && (member!=="field" || index==="+" || sub!=="type"))) throw Error("This declaration changed. Reload the model.")
    if (parts[0]==="field") typeEditor(f,domain,owner,base,parts)
    else memberEditor(f,project,owner,base,parts)
  } else if ((kind==="object" || kind==="interface") && (owner || name==="+")) {
    ownerForm(f,project,domain,kind,owner)
    if (owner && kind==="interface") {
      const id=domain.namespace+"."+owner.name
      f.panel.starters=domains.flatMap(d=>d.objects.filter(o=>o.implements.includes(id)).map(o=>entry(d.namespace+"/object/"+o.name,o.name,d.namespace,"Implements")))
    }
  } else if (!kind) domainForm(f,project,domain)
  else throw Error("This declaration changed. Reload the model.")
  f.action("check","Check model",()=>{
    const result=compile()
    return {readOnly:true,message:"Model admitted.",lines:["Definition receipt · "+result.receipt]}
  },"quiet")
}
