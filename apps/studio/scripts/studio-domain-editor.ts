import type { DraftDomain, DraftObject, DraftInterface, Blueprint } from "../exact/studio-schema.ts"
import { domainTitle, modelGraph, objectTitle, plainName } from "../exact/model-graph.ts"
import type { Compilation } from "./studio-compile.ts"
import { choice, entry, fieldValue, quantity, type Context, type Form, type Result } from "./studio-form.ts"
import { kindOptions, memberEditor, simpleKinds } from "./studio-member-editor.ts"
import { FormRefusal } from "./studio-form-errors.ts"
import { identityFields } from "./studio-identity.ts"
import { DraftRefusal, kindName } from "./studio-refusal.ts"
import { typeEditor } from "./studio-type-editor.ts"
import { packSetup, studioPacks } from "./studio-packs.ts"

const list=(text:string)=>text.split(",").map(value=>value.trim()).filter(Boolean)
const go=(item:string)=>({item,readOnly:true,message:""})
const scopes=["org","tenant","environment","workspace","business_unit"] as const

const zoneNames = [...new Set(["UTC",...Intl.supportedValuesOf("timeZone")])]
const relations = {one:"One",optional:"Optional",many:"Many",oneOrMore:"One or more"}
const scopeLabels = {org:"Organization",tenant:"Tenant",environment:"Environment",workspace:"Workspace",business_unit:"Business unit"}

function domainForm(f:Form,ctx:Context,domain?:DraftDomain) {
  const {project}=ctx
  const domains=project.domains ?? []
  const packs=studioPacks(ctx.dir).map(pack=>choice(pack.id,pack.first.title))
  for (const id of [domain?.pack?.id,...domain?.pack?.requires ?? []])
    if (id && !packs.some(item=>item.id===id)) packs.push(choice(id))
  const dutyName=(id:string)=>{
    const owner=project.objects.find(object=>Object.values(object.bindings).includes(id)), duty=project.duties.find(item=>item.id===id)
    return owner && duty ? owner.name+" · "+duty.label : duty?.label ?? plainName(id)
  }
  const roles=[...new Set([...project.duties.map(d=>d.id),...domains.flatMap(d=>d.readerRoles ?? [])])]
  f.heading(domain ? domainTitle(domain) : "New domain","Group related objects and choose who can read them.")
  f.field("name","Name",domain?.name ?? domain?.namespace ?? "",[],"Choose a name your team will recognize.")
  if (!domain) f.field("namespace","Permanent ID","",[],"Other domains use this namespace to refer to your objects. You can change it until you create the domain.")
  else f.note(domain.namespace)
  f.field("version","Version",domain?.version ?? "1.0.0",[],"Identifies this version when you publish.")
  f.chips("scope","Keep records separate by",scopes.map(id=>choice(id,scopeLabels[id])),domain?.scope ?? ["org","environment"],
    "Each selected boundary separates records that would otherwise be shared.")
  const zones=domain?.timezone && !zoneNames.includes(domain.timezone) ? [domain.timezone,...zoneNames] : zoneNames
  f.select("timezone","Time zone",[choice("","Not set"),...zones.map(id=>choice(id,id.replaceAll("_"," ")))],domain?.timezone ?? "",
    "Sets the local time used for dates and schedules.")
  f.chips("readerRoles","Who can read",roles.map(id=>choice(id,dutyName(id))),domain?.readerRoles ?? [],
    "Leave this empty to create a dedicated reader role for this domain.",true)
  f.select("pack","Include in",[choice("","No pack"),...packs],domain?.pack?.id ?? "","Choose which installed pack this domain belongs to.")
  f.field("revision","Pack version",domain?.pack?.revision,[],"Pins this domain to a specific pack release.")
  f.chips("requires","Depends on",packs,domain?.pack?.requires ?? [],"These packs must be part of the model before publishing.")
  if (!domain) {
    f.permanent("namespace","name","name")
    f.rest("scope","readerRoles","timezone","version","pack","revision","requires")
  }
  f.action("save",domain?"Save domain":"Create domain",values=>{
    const name=fieldValue(values,"name") || values.namespace || ""
    const namespace=domain?.namespace ?? fieldValue(values,"namespace")
    if (!name) throw new FormRefusal("Give this domain a name.","name")
    if (!domain && domains.some(item=>item.namespace===namespace)) throw new FormRefusal("Another domain already uses this ID.","namespace")
    const scope=list(fieldValue(values,"scope")).map(id=>{
      const match=scopes.find(key=>key===id)
      if (!match) throw Error("Unknown scope "+id+".")
      return match
    })
    if (!scope.length || new Set(scope).size!==scope.length) throw Error("Choose one or more distinct scopes.")
    const next:DraftDomain=domain ?? {namespace,version:"",scope,access:namespace+".reader",objects:[],interfaces:[],settings:[],declarations:[]}
    next.name=name
    next.scope=scope
    next.version=fieldValue(values,"version")
    next.readerRoles=list(values.readerRoles || namespace.replaceAll(".","_")+"_reader")
    if (values.timezone) next.timezone=values.timezone
    else delete next.timezone
    const requires=list(values.requires ?? "")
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

function ownerForm(f:Form,project:Blueprint,domain:DraftDomain,kind:string,missing:(object:string)=>Result,owner?:DraftObject|DraftInterface) {
  const isObject=kind==="object"
  const object=owner && "unique" in owner ? owner : undefined
  f.heading(!owner ? (isObject?"New object":"New interface") : isObject ? objectTitle(owner as DraftObject) : plainName(owner.name),isObject ? domainTitle(domain) : "An interface name is published through the objects that implement it.")
  if (!isObject) f.field("name","Interface name",owner?.name,[],"Start with a capital letter, for example Parcel.")
  let saveLook:ReturnType<typeof identityFields>|undefined
  if (isObject) {
    f.field("title",object?"Display name":"Object name",object?.title)
    if (!object) f.field("name","Permanent ID","",[],"Start with a capital letter, for example Parcel.")
    if (object) f.panel.terms.push({id:plainName(object.name),kind:"placeholder",flag:false})
    f.field("description","Description",object?.description)
    const look=object && identityFields(f,project,domain.namespace+"."+object.name)
    if (look) saveLook=look
    if (!object || object.implements.length<2) f.select("anchor","Kind of object",kindOptions(project,object?.implements).filter(item=>object || simpleKinds.includes(item.id)),
      object ? object.implements[0] ?? "core.Process" : "core.Process","Tells the engine how to treat these records. Process suits anything that moves through stages.")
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
  if (isObject && !object) {
    f.permanent("name","type","title")
    f.permanent("extends")
    f.rest("description","markings","consumption")
  }
  f.action("save",owner?"Save properties":isObject?"Create object":"Create interface",values=>{
    const name=object?.name ?? fieldValue(values,"name")
    if ([...domain.objects,...domain.interfaces].some(item=>item!==owner && item.name===name)) throw new FormRefusal("This name is already in use.",isObject?"title":"name")
    if (!isObject && owner && owner.name!==name) {
      const current=domain.namespace+"."+owner.name
      for (const candidate of project.domains ?? []) for (const type of candidate.objects)
        type.implements=type.implements.map(anchor=>anchor===current ? domain.namespace+"."+name : anchor)
      owner.name=name
    }
    if (isObject) {
      const next:DraftObject=object ?? {name,fields:[],links:[],unique:[],ownedRows:[],implements:["core.Process"]}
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
      if (object) saveLook?.(object,values)
      const before=next.implements[0]
      if (values.anchor) next.implements[0]=values.anchor
      if (!object) domain.objects.push(next)
      if (next.implements[0]!==before) return {item:domain.namespace+"/"+kind+"/"+name,...missing(domain.namespace+"."+name)}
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
    ...domain.objects.map(item=>entry(ns+"/object/"+item.name,objectTitle(item),quantity(item.fields.length,"field"),"Object")),
    ...domain.interfaces.map(item=>entry(ns+"/interface/"+item.name,plainName(item.name),"","Interface")),
    ...domain.settings.map((item,i)=>entry(ns+"/setting/"+i,plainName(item.key),item.effectiveFrom,"Setting")),
    ...domain.declarations.map((item,i)=>entry(ns+"/declaration/"+i,typeof item.spec.label==="string" && item.spec.label ? item.spec.label : plainName(item.id),item.owner && plainName(item.owner),item.kind)),
  ]
  const base=ns+("/"+("unique" in owner?"object":"interface")+"/"+owner.name)
  const rows=[entry(base,plainName(owner.name),ns,"Properties")]
  if ("unique" in owner) {
    rows.push(entry(base+"/field/+","Add field"),
      ...owner.fields.map((field,i)=>entry(base+"/field/"+i,plainName(field.name),field.type.kind,"Field")),
      entry(base+"/key/+","Add unique key"),
      ...owner.unique.map((key,i)=>entry(base+"/key/"+i,key.map(plainName).join(" + "),"","Unique")),
      entry(base+"/series/0",owner.namingSeries ? plainName(owner.namingSeries.property ?? "Number") : "Add numbering series",owner.namingSeries?.prefix,owner.namingSeries?"Series":""),
      entry(base+"/link/+","Add relationship"),
      ...owner.links.map((link,i)=>entry(base+"/link/"+i,plainName(link.name),plainName(link.target),relations[link.cardinality])),
      entry(base+"/owned/+","Add owned collection"),
      ...owner.ownedRows.map((row,i)=>entry(base+"/owned/"+i,plainName(row.name),plainName(row.of),"Owned")),
      entry(base+"/implements/+","Implement interface"),
      ...owner.implements.map((item,i)=>entry(base+"/implements/"+i,kindName(item),"","Implements")))
  }
  return rows
}

export function ontologyEditor(f:Form,ctx:Context,compile:(draft?:Blueprint)=>Compilation) {
  const {project}=ctx
  const domains=project.domains ?? []
  const selected=f.panel.item || domains[0]?.namespace || "+"
  const [ns,kind,name,...parts]=selected.split("/")
  const domain=domains.find(d=>d.namespace===ns)
  const owner=kind==="object"?domain?.objects.find(o=>o.name===name):kind==="interface"?domain?.interfaces.find(o=>o.name===name):undefined
  const outline=[entry("+","New domain"),entry("+packs","Install a pack"),
    ...domains.flatMap(d=>[entry(d.namespace,domainTitle(d),d.pack?.id || quantity(d.objects.length,"object"),"Domain"),
      ...d.objects.map(o=>entry(d.namespace+"/object/"+o.name,objectTitle(o),domainTitle(d),"Object")),
      ...d.interfaces.map(o=>entry(d.namespace+"/interface/"+o.name,plainName(o.name),domainTitle(d),"Interface"))]),
    ...project.objects.map(o=>entry("+app/"+o.source,o.name,"","App object"))]
  f.list("Model","Select a domain, object or interface to inspect its declarations.","Outline",outline)
  f.panel.item=selected
  const drawn=modelGraph(project)
  if (drawn.cards.length) f.panel.path=drawn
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
    f.heading(object.name,"")
    if (ctx.editor.assign) {
      const look=identityFields(f,project,object.source)
      f.action("look","Save icon and colour",values=>{
        look(object,values)
        return {}
      })
    }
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
  const needed=(error:DraftRefusal)=>{
    const place=domains.flatMap(d=>d.objects.map(item=>({id:d.namespace+"."+item.name,base:d.namespace+"/object/"+item.name}))).find(item=>item.id===error.object)
    return place ? error.missing.map(item=>entry(place.base+"/"+item.id,item.label,item.values.length <= 12 ? item.values.map(plainName).join(", ") : "",item.wrong ? "Change" : "Add")) : []
  }
  const missing=(object:string):Result=>{
    const {pack:_,...home}=domain
    const objects=home.objects.filter(item=>home.namespace+"."+item.name===object || item.extends)
    const alone={...project,objects:[],apps:[],domains:[{...home,interfaces:[],settings:[],declarations:[],objects:objects.some(item=>item.extends) ? home.objects : objects}]}
    try { compile(alone) } catch (error) { if (error instanceof DraftRefusal && error.object===object) return {message:"Saved. "+error.message,checks:needed(error)} }
    return {}
  }
  if (kind==="setting" && name) typeEditor(f,domain,undefined,domain.namespace,[kind,name,...parts],project)
  else if (kind==="declaration") {
    const declaration=domain.declarations[Number(name)]
    if (declaration) f.heading(plainName(declaration.id),"View only")
  } else if (owner && parts.length) {
    if (!("unique" in owner)) throw Error("Choose an object to edit its members.")
    const [member,index,sub]=parts
    if (!member || !index || !f.panel.starters.some(row=>row.id===base+"/"+member+"/"+(index.startsWith("+") ? "+" : index)) ||
        (sub!==undefined && (member!=="field" || index.startsWith("+") || sub!=="type"))) throw Error("This declaration changed. Reload the model.")
    if (parts[0]==="field") typeEditor(f,domain,owner,base,parts,project,()=>missing(ns+"."+owner.name))
    else memberEditor(f,project,owner,base,parts,()=>missing(ns+"."+owner.name))
  } else if ((kind==="object" || kind==="interface") && (owner || name==="+")) {
    ownerForm(f,project,domain,kind,missing,owner)
    if (owner && kind==="interface") {
      const id=domain.namespace+"."+owner.name
      f.panel.starters=domains.flatMap(d=>d.objects.filter(o=>o.implements.includes(id)).map(o=>entry(d.namespace+"/object/"+o.name,objectTitle(o),domainTitle(d),"Implements")))
    }
  } else if (!kind) domainForm(f,ctx,domain)
  else throw Error("This declaration changed. Reload the model.")
  f.action("check","Check model",()=>{
    let result:Compilation
    try { result=compile() } catch (error) {
      if (!(error instanceof DraftRefusal) || !error.missing.length) throw error
      return {readOnly:true,outcome:"refused",message:error.message,checks:needed(error)}
    }
    return {readOnly:true,message:"Model admitted.",lines:["Definition receipt · "+result.receipt]}
  },"quiet")
}
