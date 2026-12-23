import { enforcedRules } from "../exact/record-model.ts"
import type { AppRole, Blueprint, Comparison, CompanyObject } from "../exact/blueprint.ts"
import type { AccessChange, AccessCondition, AccessGain, AccessGridCell, AccessGridColumn, AccessGridGroup, AccessPerson, AccessRisk, AccessSource, PersonAccess, PersonRole } from "../exact/access-matrix.ts"
import { recordAccess } from "../exact/records.ts"
import type { FinancePolicyReader } from "./studio-finance.ts"
import { keyFor } from "./studio-form.ts"
import { companyGrants } from "./studio-ontology.ts"
import { allowedEndpoints } from "./studio-permissions.ts"
import { amountActions } from "./studio-template-limits.ts"
import { assignedApps, assignedRoles, checkBlueprint, type Person } from "./studio-project.ts"
import { told } from "./studio-told.ts"

export type AccessAction = {
  id: string
  key: string
  label: string
  detail: string
  read: boolean
  endpoint: string
  holders: Map<string,AccessCondition[]>
}
export type AccessObject = { source: string; label: string; fixed: boolean; origin?: "source"; actions: AccessAction[] }

const words = (value: string) => value.split(/[._-]/).filter(Boolean).join(" ").replace(/^./,first=>first.toUpperCase())
const condition = (kind: AccessCondition["kind"],field = "",operator = "",value = ""): AccessCondition => ({kind,field,operator,value})
const actors = {different_creator:"creator",different_updater:"updater",different_both:"both"} as const

function compare(object: CompanyObject,kind: "when" | "rule",test: Comparison) {
  return condition(kind,object.model.fields.find(field=>field.key===test.field)?.label ?? test.field,test.operator,test.value)
}

function recordActions(object: CompanyObject): AccessAction[] {
  const access = recordAccess(object)
  const {steps,rules} = object.model
  const plain = (roles: string[],conditions: AccessCondition[] = []) => new Map(roles.map(role=>[role,conditions] as const))
  const stage = (key: string) => words(key)
  const listed = new Map(access.actions.map(action=>[action.key,action]))
  return [
    {id:access.read.id,key:"read",label:"View records",detail:"",read:true,endpoint:"/v1/objects/"+access.read.objectType,holders:plain(access.read.roles)},
    ...["create","edit",...steps.map(step=>step.key)].flatMap(key=>{
      const action = listed.get(key)
      if (!action) return []
      const step = steps.find(item=>item.key===key)
      const separated = rules.filter(rule=>(rule.on==="all" || rule.on===key) && rule.kind && rule.kind!=="condition")
      const conditions = [
        ...(step?.independent ? [condition("both")] : []),
        ...separated.flatMap(rule=>[
          condition(actors[rule.kind as keyof typeof actors]),
          ...(rule.when ?? []).map(test=>compare(object,"rule",test)),
        ]),
        ...(step?.when ?? []).map(test=>compare(object,"when",test)),
      ]
      return [{id:action.id,key,label:step?.label ?? (key==="create" ? "Create records" : "Edit new records"),
        detail:step ? stage(step.from)+" → "+stage(step.to) : "",read:false,endpoint:"/v2/actions/"+action.id,holders:plain(action.roles,conditions)}]
    }),
  ]
}

function financeActions(object: CompanyObject,readPolicy: FinancePolicyReader): AccessAction[] {
  const policy = readPolicy(object)
  const actions = new Map<string,AccessAction>()
  function add(id: string,label: string,endpoint: string,duty: string) {
    const action = actions.get(id) ?? {id,key:id,label,detail:"",read:false,endpoint,holders:new Map<string,AccessCondition[]>()}
    action.holders.set(duty,[])
    actions.set(id,action)
  }
  for (const [duty,ids] of Object.entries(policy.grants)) for (const id of ids) {
    const name = id.split(".").at(-1)!
    add(id,amountActions(object).find(action=>action.id===name)?.label ?? words(name),"/v2/actions/"+id,duty)
  }
  for (const [duty,fields] of Object.entries(policy.reveal)) for (const field of fields) add(object.source+":reveal:"+field,"Reveal "+words(field.split(".").at(-1)!).toLowerCase(),"",duty)
  for (const [duty,fields] of Object.entries(policy.declassify)) for (const field of fields) add(object.source+":share:"+field,"Share "+words(field.split(".").at(-1)!).toLowerCase(),"",duty)
  const restrict = (id: string,item: AccessCondition) => {
    const action = actions.get(id)
    if (action) for (const [duty,current] of action.holders) action.holders.set(duty,[...current,item])
  }
  for (const check of policy.abac?.makerChecker ?? []) restrict(check.action,condition("requester",check.requesterField))
  for (const rule of object.model.rules) restrict(object.source+"."+rule.on,condition("when","Amount",rule.operator,rule.value))
  return [{id:object.source+":read",key:"read",label:"View records",detail:"",read:true,endpoint:"/v1/objects/"+object.source+".Record",
    holders:new Map(Object.values(object.bindings).map(duty=>[duty,[]]))},...actions.values()]
}

export function accessObjects(project: Blueprint,readPolicy: FinancePolicyReader,source: readonly AccessObject[] = []): AccessObject[] {
  return [
    ...project.objects.map(object=>({source:object.source,label:object.name,fixed:object.kind!=="records",
      actions:object.kind==="records" ? recordActions(object) : financeActions(object,readPolicy)})),
    ...(project.domains ?? []).map(domain=>{
      const holders = () => new Map((domain.readerRoles ?? []).map(role=>[role,[] as AccessCondition[]]))
      return {source:"domain:"+domain.namespace,label:domain.name || words(domain.namespace),fixed:true,actions:[
        {id:domain.namespace+":read",key:"read",label:"View records",detail:"",read:true,endpoint:"",holders:holders()},
        ...domain.declarations.filter(item=>item.kind==="action").map(item=>({id:domain.namespace+"."+item.id,key:item.id,label:words(item.id),detail:"",
          read:false,endpoint:"/v2/actions/"+domain.namespace+"."+item.id,holders:holders()})),
      ]}
    }),
    ...source,
  ]
}

export function roleLabels(project: Blueprint) {
  const shared = new Set(project.duties.map(duty=>duty.label).filter((label,index,labels)=>labels.indexOf(label)!==index))
  return new Map(project.duties.map(({id,label})=>{
    const used = project.objects.filter(object=>Object.values(object.bindings).includes(id)).map(object=>object.name)
    return [id,shared.has(label) && used.length ? label+" · "+used.join(", ") : label] as const
  }))
}

export function roleChoice(project: Blueprint,id: string) {
  const {label} = project.duties.find(duty=>duty.id===id)!
  const used = project.objects.filter(object=>Object.values(object.bindings).includes(id)).map(object=>object.name)
  return label+" · "+(used.join(", ") || "not used in an app yet")
}

export const cellKey = (source: string,action: string,duty: string) => JSON.stringify([source,action,duty])

export function accessColumns(project: Blueprint,source: string,objects: readonly AccessObject[] = []): AccessGridColumn[] {
  const grants = companyGrants(project), labels = roleLabels(project)
  const here = new Set([...Object.values(project.objects.find(object=>object.source===source)?.bindings ?? {}),
    ...objects.filter(object=>object.source===source).flatMap(object=>object.actions.flatMap(action=>[...action.holders.keys()]))])
  return project.duties.map(duty=>({here:!source || here.has(duty.id),id:duty.id,label:labels.get(duty.id)!,people:grants.filter(grant=>grant.duty===duty.id).length}))
}

export function accessGroups(project: Blueprint,live: Blueprint,readPolicy: FinancePolicyReader,first: string,editable: boolean,source: readonly AccessObject[] = []): AccessGridGroup[] {
  const before = new Map(accessObjects(live,readPolicy,source).flatMap(object=>object.actions.map(action=>[object.source+"/"+action.id,action.holders] as const)))
  const liveObjects = new Set(live.objects.map(object=>object.source))
  const objects = accessObjects(project,readPolicy,source)
  return [...objects.filter(object=>object.source===first),...objects.filter(object=>object.source!==first)].map(object=>({
    id:object.source,label:object.label,fixed:object.fixed,source:object.origin==="source",rows:object.actions.map(action=>{
      const prior = before.get(object.source+"/"+action.id)
      const compared = object.fixed ? !!prior : liveObjects.has(object.source)
      return {id:object.source+"/"+action.id,label:action.label,detail:action.detail,cells:project.duties.map((duty): AccessGridCell=>{
        const held = action.holders.get(duty.id), old = prior?.get(duty.id)
        const shown = held ?? (compared ? old : undefined) ?? []
        return {id:cellKey(object.source,action.key,duty.id),row:object.source+"/"+action.id,column:duty.id,read:action.read,
          state:!held ? "none" : held.length ? "checked" : "allowed",
          change:!compared ? "none" : !!held!==!!old ? (held ? "added" : "removed") : held && JSON.stringify(held)!==JSON.stringify(old) ? "changed" : "none",
          conditions:held ? shown : [],locked:object.fixed ? "fixed" : editable ? "" : "manage"}
      })}
    }),
  }))
}

function applyModel(object: CompanyObject,label: string,action: string,duty: string) {
  const {roles,steps} = object.model
  const current = roles.find(role=>object.bindings[role.key]===duty)
  if (action==="read" && current) {
    if (steps.some(step=>step.role===current.key)) throw Error("This role still does a step here. Give that step to another role first.")
    if (current.create && !roles.some(role=>role!==current && role.create)) throw Error("Someone has to create records. Give Create records to another role first.")
    if (current.edit && !roles.some(role=>role!==current && role.edit)) throw Error("Someone has to edit new records. Give Edit new records to another role first.")
    roles.splice(roles.indexOf(current),1)
    delete object.bindings[current.key]
    return "removed"
  }
  let role = current
  if (!role) {
    const base = keyFor(label).replace(/^[^a-z]+/,"").slice(0,20) || "role"
    let key = base
    for (let index=2; roles.some(item=>item.key===key); index++) key = base+"_"+index
    role = {key,label,create:false,edit:false} satisfies AppRole
    roles.push(role)
    object.bindings[key] = duty
  }
  if (action==="read") return "added"
  if (action==="create" || action==="edit") {
    if (role[action] && !roles.some(item=>item!==role && item[action]))
      throw Error(action==="create" ? "Someone has to create records. Give this to another role first." : "Someone has to edit new records. Give this to another role first.")
    role[action] = !role[action]
    return role[action] ? "added" : "removed"
  }
  const step = steps.find(item=>item.key===action)
  if (!step) throw Error("This action changed. Reload the page.")
  if (step.role===role.key) throw Error("One role does this step. Choose the role that should do it instead.")
  step.role = role.key
  return "moved"
}

export function toggleAccess(project: Blueprint,people: Person[],key: string) {
  const parts: unknown = JSON.parse(key)
  if (!Array.isArray(parts) || parts.length!==3 || parts.some(part=>typeof part!=="string")) throw Error("Choose a cell in the grid.")
  const [source,action,dutyId] = parts as [string,string,string]
  const next = structuredClone(project)
  const object = next.objects.find(item=>item.source===source), duty = next.duties.find(item=>item.id===dutyId)
  if (!object || !duty) throw Error("This role or object changed. Reload the page.")
  if (object.kind!=="records") throw Error("The app sets this access. Assign the role to people instead.")
  const row = recordActions(object).find(item=>item.key===action)
  const label = row?.label ?? (action==="create" ? "Create records" : "Edit new records")
  const from = next.duties.find(item=>item.id===[...row?.holders.keys() ?? []][0])?.label ?? ""
  const effect = applyModel(object,duty.label,action,dutyId)
  checkBlueprint(next,people)
  project.objects = next.objects
  return effect==="added" ? duty.label+" can now "+label.toLowerCase()+" in "+object.name+"."
    : effect==="removed" ? duty.label+" can no longer "+label.toLowerCase()+" in "+object.name+"."
    : label+" in "+object.name+" moved from "+from+" to "+duty.label+"."
}

export function togglePerson(project: Blueprint,live: Blueprint,people: Person[],user: string,dutyId: string) {
  const person = people.find(item=>item.id===user), duty = project.duties.find(item=>item.id===dutyId)
  if (!person || !duty) throw Error("This person or role changed. Reload the page.")
  const held = project.assignments.some(grant=>grant.user===user && grant.duty===dutyId)
  const assignments = held ? project.assignments.filter(grant=>grant.user!==user || grant.duty!==dutyId) : [...project.assignments,{user,duty:dutyId}]
  const order = new Map(live.assignments.map((grant,index)=>[JSON.stringify([grant.user,grant.duty]),index]))
  const place = (grant: Blueprint["assignments"][number]) => order.get(JSON.stringify([grant.user,grant.duty])) ?? order.size
  assignments.sort((a,b)=>place(a)-place(b))
  checkBlueprint({...project,assignments},people)
  project.assignments = assignments
  const still = (project.groups ?? []).filter(group=>group.members.includes(user) && group.duties.includes(dutyId)).map(group=>group.label)
  return !held ? told("{person} now has {role}.",{person:person.name,role:duty.label}) : still.length ? told("{person} still has {role} through {names}.",{person:person.name,role:duty.label,names:still.join(", ")})
    : told("{person} no longer has {role}.",{person:person.name,role:duty.label})
}

export function accessPeople(project: Blueprint,people: Person[]): AccessPerson[] {
  const labels = roleLabels(project)
  const held = new Map<string,string[]>()
  for (const {user,duty} of companyGrants(project)) held.set(user,[...held.get(user) ?? [],labels.get(duty) ?? duty])
  return people.map(({id,name})=>({id,name,roles:held.get(id) ?? [],groups:(project.groups ?? []).filter(group=>group.members.includes(id)).map(group=>group.label)}))
}

export function personAccess(project: Blueprint,live: Blueprint,person: Person,readPolicy: FinancePolicyReader,seen: (user: string,roles: readonly string[]) => string[] = () => [],source: readonly AccessObject[] = []): PersonAccess {
  const duties = assignedRoles(project,person.id)
  const permits = allowedEndpoints(project,duties,readPolicy)
  const labels = roleLabels(project)
  const direct = new Set(project.assignments.filter(grant=>grant.user===person.id).map(grant=>grant.duty))
  const before = new Set(live.assignments.filter(grant=>grant.user===person.id).map(grant=>grant.duty))
  const groupsFor = (duty: string) => (project.groups ?? []).filter(group=>group.members.includes(person.id) && group.duties.includes(duty)).map(({key,label})=>({id:key,label}))
  const roles: PersonRole[] = project.duties.map(duty=>({id:duty.id,label:labels.get(duty.id)!,direct:direct.has(duty.id),groups:groupsFor(duty.id),
    change:direct.has(duty.id)===before.has(duty.id) ? "" : direct.has(duty.id) ? "added" : "removed"}))
  const holds = (role: PersonRole) => role.direct || role.groups.length>0
  const sources = (duty: string): AccessSource[] => [
    ...(direct.has(duty) ? [{role:duty,label:labels.get(duty) ?? duty,group:""}] : []),
    ...groupsFor(duty).map(group=>({role:duty,label:labels.get(duty) ?? duty,group:group.label})),
  ]
  return {
    id:person.id,name:person.name,
    apps:[...new Set([...seen(person.id,duties),...assignedApps({blueprint:project,pages:[]},person.id).catalog.apps.map(app=>app.title)])],
    roles:[...roles.filter(holds),...roles.filter(role=>!holds(role))],
    objects:accessObjects(project,readPolicy,source).map(object=>({id:object.source,label:object.label,actions:object.actions.map(action=>{
      const giving = [...action.holders.keys()].filter(duty=>duties.includes(duty))
      const allowed = action.endpoint ? permits(action.endpoint) : giving.length>0
      if (allowed!==(giving.length>0)) throw Error("The access page and the server disagree about "+action.id+".")
      return {id:action.id,label:action.label,read:action.read,allowed,sources:giving.flatMap(sources),
        conditions:giving.length ? action.holders.get(giving[0]!)! : [],
        givers:allowed ? [] : [...action.holders.keys()].map(duty=>labels.get(duty) ?? duty)}
    })})),
  }
}

export function accessRisks(project: Blueprint,people: Person[],readPolicy: FinancePolicyReader): AccessRisk[] {
  const names = new Map(people.map(person=>[person.id,person.name]))
  const members = new Map<string,string[]>()
  for (const {user,duty} of companyGrants(project)) members.set(duty,[...members.get(duty) ?? [],user])
  const risks: AccessRisk[] = []
  for (const object of accessObjects(project,readPolicy)) {
    const model = project.objects.find(item=>item.source===object.source)?.model
    const holders = (action: AccessAction) => new Set([...action.holders.keys()].flatMap(duty=>members.get(duty) ?? []))
    const create = object.actions.find(action=>action.key==="create")
    const creators = create ? holders(create) : new Set<string>()
    for (const action of object.actions) {
      const users = holders(action)
      const risk = (kind: AccessRisk["kind"],ids: Iterable<string> = [],conditions: AccessCondition[] = []) => risks.push({id:object.source+"/"+action.id+"/"+kind,
        kind,group:object.source,row:object.source+"/"+action.id,roles:[...action.holders.keys()],object:object.label,action:action.label,people:[...ids].map(id=>names.get(id) ?? "Former member"),conditions})
      if (!users.size) {
        if (!action.read && (!object.fixed || action.endpoint)) risk("nobody")
        continue
      }
      const step = model?.steps.find(item=>item.key===action.key)
      if (!step || !create) continue
      const rules = enforcedRules(model!).filter(rule=>(rule.on==="all" || rule.on===step.key) && (rule.kind==="different_creator" || rule.kind==="different_both"))
      const both = [...users].filter(user=>creators.has(user))
      if (step.independent || rules.some(rule=>!rule.when?.length)) {
        if (creators.size===1 && users.size===1 && both.length===1) risk("stuck",both)
      } else if (both.length && (step.from!==model!.initial || [...action.holders.keys()].some(duty=>!create.holders.has(duty)))) {
        const partial = rules.flatMap(rule=>(rule.when ?? []).map(test=>compare(project.objects.find(item=>item.source===object.source)!,"rule",test)))
        risk(partial.length ? "partial" : "self",both,partial)
      }
    }
  }
  const order = {self:0,stuck:1,partial:2,nobody:3}
  return risks.sort((left,right)=>order[left.kind]-order[right.kind])
}

export function countChanges(live: Blueprint,project: Blueprint,readPolicy: FinancePolicyReader) {
  const before = new Map(accessObjects(live,readPolicy).map(object=>[object.source,object]))
  let count = 0
  for (const object of accessObjects(project,readPolicy)) {
    const old = before.get(object.source)
    if (!old) continue
    const acted = new Set<string>(), read: string[] = []
    for (const id of new Set([...object.actions,...old.actions].map(action=>action.id))) {
      const next = object.actions.find(action=>action.id===id), prior = old.actions.find(action=>action.id===id)
      const added = [...next?.holders.keys() ?? []].filter(duty=>!prior?.holders.has(duty)), removed = [...prior?.holders.keys() ?? []].filter(duty=>!next?.holders.has(duty))
      if ((next ?? prior)!.read) read.push(...added,...removed)
      else {
        count += Math.max(added.length,removed.length)
        for (const duty of [...added,...removed]) acted.add(duty)
      }
    }
    count += read.filter(duty=>!acted.has(duty)).length
  }
  const pairs = (blueprint: Blueprint) => new Set(blueprint.assignments.map(grant=>JSON.stringify([grant.user,grant.duty])))
  const groups = (blueprint: Blueprint) => new Map((blueprint.groups ?? []).map(group=>[group.key,JSON.stringify([group.members,group.duties])]))
  const held = pairs(live), next = pairs(project), oldGroups = groups(live), nextGroups = groups(project)
  return count+[...held].filter(pair=>!next.has(pair)).length+[...next].filter(pair=>!held.has(pair)).length+
    [...new Set([...oldGroups.keys(),...nextGroups.keys()])].filter(key=>oldGroups.get(key)!==nextGroups.get(key)).length
}

export function accessChanges(live: Blueprint,project: Blueprint,people: Person[],before: FinancePolicyReader,after: FinancePolicyReader,source: readonly AccessObject[] = []): AccessChange[] {
  const held = (blueprint: Blueprint,readPolicy: FinancePolicyReader) => {
    const byDuty = new Map<string,[string,AccessGain][]>()
    for (const object of accessObjects(blueprint,readPolicy,source)) for (const action of object.actions) for (const duty of action.holders.keys())
      byDuty.set(duty,[...byDuty.get(duty) ?? [],[object.source+"/"+action.id,{action:action.label,object:object.label}]])
    const users = new Map<string,Map<string,AccessGain>>()
    for (const {user,duty} of companyGrants(blueprint)) {
      const actions = users.get(user) ?? new Map<string,AccessGain>()
      for (const [id,gain] of byDuty.get(duty) ?? []) actions.set(id,gain)
      users.set(user,actions)
    }
    return users
  }
  const old = held(live,before), next = held(project,after)
  const names = new Map(people.map(person=>[person.id,person.name]))
  return [...new Set([...old.keys(),...next.keys()])].flatMap(id=>{
    const prior = old.get(id) ?? new Map<string,AccessGain>(), current = next.get(id) ?? new Map<string,AccessGain>()
    const gains = [...current].filter(([key])=>!prior.has(key)).map(([,gain])=>gain)
    const loses = [...prior].filter(([key])=>!current.has(key)).map(([,gain])=>gain)
    return gains.length || loses.length ? [{id,person:names.get(id) ?? "Former member",gains,loses}] : []
  })
}
